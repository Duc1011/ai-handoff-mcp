use crate::autostart;
use crate::context::{self, ProjectContextSnapshot};
use crate::env_config::{
    canonical_clean_dir, detect_sensitive_paths, ensure_env_initialized, generate_key,
    has_forwarding_header, is_path_denied, read_config_from_env_file, strip_quotes, unique_paths,
    validate_app_token, write_env_config, EnvConfig, DEFAULT_COMMAND_TIMEOUT, DEFAULT_MAX_OUTPUT,
};
use crate::hub::{read_recent_audit, Checkpoint, CreateTaskInput, HubStore};
use crate::pipeline::{CliPayload, PipelineManager, PipelineStepInput, StartPipelineRequest};
use crate::router::{self, AiChannelStatus};
use chrono::Local;
use serde::Serialize;
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_LOG_LINES: usize = 200;
const MAX_BODY_BYTES: u64 = 2 * 1024 * 1024;
const INDEX_HTML: &str = include_str!("../ui/index.html");

pub fn hide_window(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

pub enum AppEvent {
    ShowWindow,
    FocusWindow,
    ToggleServer,
    Quit,
    ServerStateChanged,
    PickFolder {
        reply_tx: std::sync::mpsc::Sender<Option<PathBuf>>,
    },
    PickImages {
        reply_tx: std::sync::mpsc::Sender<Vec<PathBuf>>,
    },
}

#[derive(Debug, Clone)]
pub struct LogBuffer {
    lines: VecDeque<String>,
    max_lines: usize,
}

impl LogBuffer {
    pub fn new(max_lines: usize) -> Self {
        Self {
            lines: VecDeque::with_capacity(max_lines),
            max_lines,
        }
    }

    pub fn push_line(&mut self, line: &str) {
        let cleaned = line.trim_end();
        if cleaned.is_empty() {
            return;
        }
        let stamp = Local::now().format("%H:%M:%S");
        self.lines.push_back(format!("[{}] {}", stamp, cleaned));
        while self.lines.len() > self.max_lines {
            self.lines.pop_front();
        }
    }

    pub fn push_system(&mut self, msg: &str) {
        self.push_line(msg);
    }

    pub fn clear(&mut self) {
        self.lines.clear();
    }

    pub fn get_lines(&self) -> Vec<String> {
        self.lines.iter().cloned().collect()
    }
}

struct ManagedChild {
    gen: u64,
    pid: u32,
    child: Child,
}

struct InnerState {
    next_server_gen: u64,
    server: Option<ManagedChild>,
    server_starting: bool,
    stopping_server: bool,
    quitting: bool,
    last_error: String,
    server_logs: LogBuffer,
    project_context: Option<ProjectContextSnapshot>,
}

impl InnerState {
    fn new() -> Self {
        Self {
            next_server_gen: 1,
            server: None,
            server_starting: false,
            stopping_server: false,
            quitting: false,
            last_error: String::new(),
            server_logs: LogBuffer::new(MAX_LOG_LINES),
            project_context: None,
        }
    }

    fn refresh_children(&mut self) {
        if let Some(ref mut mc) = self.server {
            if let Ok(Some(_)) = mc.child.try_wait() {
                self.server = None;
            }
        }
    }
}

pub struct Backend {
    pub root_dir: PathBuf,
    pub env_file: PathBuf,
    pub data_dir: PathBuf,
    pub server_file: PathBuf,
    pub app_token: String,
    pub focus_token: String,
    hub: Arc<Mutex<HubStore>>,
    pipeline: Arc<PipelineManager>,
    inner: Mutex<InnerState>,
    notify: Box<dyn Fn(AppEvent) + Send + Sync>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunningState {
    server: bool,
    starting: bool,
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
    running: RunningState,
    last_error: String,
    config: crate::env_config::PublicConfig,
    channels: Vec<AiChannelStatus>,
    fallback_order: Vec<String>,
    autostart_enabled: bool,
    autostart_server: bool,
    project_context: Option<ProjectContextSnapshot>,
    latest_checkpoint: Option<Checkpoint>,
    hub: crate::hub::HubSnapshot,
    audit: Vec<serde_json::Value>,
    cli: CliPayload,
    logs: LogsPayload,
    detected_sensitive: Vec<crate::env_config::DetectedSensitive>,
    env_file: String,
}

pub fn find_project_root() -> PathBuf {
    if let Ok(exe_path) = std::env::current_exe() {
        let mut dir = exe_path.parent().map(Path::to_path_buf);
        for _ in 0..4 {
            let Some(current) = dir else { break };
            if current.join("src").join("server.mjs").exists() {
                return current;
            }
            dir = current.parent().map(Path::to_path_buf);
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        if cwd.join("src").join("server.mjs").exists() {
            return cwd;
        }
        return cwd;
    }
    PathBuf::from(".")
}

pub fn kill_process_tree(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_window(&mut cmd);
        let _ = cmd.status();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .status();
    }
}

fn is_port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn reclaim_orphan_mcp_on_port(port: u16) -> Vec<u32> {
    #[cfg(windows)]
    {
        let script = format!(
            "$killed = @(); \
             $conns = Get-NetTCPConnection -LocalPort {} -State Listen -ErrorAction SilentlyContinue; \
             if ($conns) {{ \
                 $pids = $conns | Select-Object -ExpandProperty OwningProcess -Unique; \
                 foreach ($procId in $pids) {{ \
                     $p = Get-CimInstance Win32_Process -Filter \"ProcessId=$procId\" -ErrorAction SilentlyContinue; \
                     if ($p -and $p.Name -ieq 'node.exe' -and $p.CommandLine -match 'ai-handoff-mcp' -and $p.CommandLine -match 'server\\.mjs') {{ \
                         Stop-Process -Id $procId -Force -ErrorAction SilentlyContinue; \
                         $killed += [uint32]$procId; \
                     }} \
                 }} \
             }} \
             if ($killed.Count -gt 0) {{ $killed -join ',' }}",
            port
        );
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        hide_window(&mut cmd);
        match cmd.output() {
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout);
                text.trim()
                    .split(',')
                    .filter_map(|s| s.trim().parse::<u32>().ok())
                    .collect()
            }
            Err(_) => Vec::new(),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = port;
        Vec::new()
    }
}

fn check_health(port: u16) -> bool {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_millis(1500))
        .build();
    let url = format!("http://127.0.0.1:{}/health", port);
    match agent.get(&url).call() {
        Ok(resp) => (200..300).contains(&resp.status()),
        Err(_) => false,
    }
}

fn inject_token_into_html(html: &str, token: &str) -> String {
    let snippet = format!(
        "<script>window.__APP_TOKEN__ = {};</script>\n",
        serde_json::to_string(token).unwrap_or_else(|_| "\"\"".to_string())
    );
    if let Some(pos) = html.find("</head>") {
        let mut out = String::with_capacity(html.len() + snippet.len());
        out.push_str(&html[..pos]);
        out.push_str(&snippet);
        out.push_str(&html[pos..]);
        out
    } else if let Some(pos) = html.find("<script") {
        let mut out = String::with_capacity(html.len() + snippet.len());
        out.push_str(&html[..pos]);
        out.push_str(&snippet);
        out.push_str(&html[pos..]);
        out
    } else {
        format!("{}{}", snippet, html)
    }
}

fn valid_active_project(cfg: &EnvConfig) -> Option<String> {
    cfg.active_project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && Path::new(s).is_dir())
        .map(String::from)
}

impl Backend {
    pub fn new(
        root_dir: PathBuf,
        notify: Box<dyn Fn(AppEvent) + Send + Sync>,
    ) -> Result<Arc<Self>, String> {
        let env_file = root_dir.join(".env");
        let data_dir = root_dir.join("data");
        let server_file = root_dir.join("src").join("server.mjs");

        fs::create_dir_all(&data_dir)
            .map_err(|e| format!("Không thể tạo thư mục data: {}", e))?;
        ensure_env_initialized(&env_file)?;

        let app_token = generate_key();
        let focus_token = generate_key();
        let hub = Arc::new(Mutex::new(HubStore::new(&data_dir)));
        let pipeline = Arc::new(PipelineManager::new(data_dir.clone(), Arc::clone(&hub)));

        Ok(Arc::new(Self {
            root_dir,
            env_file,
            data_dir,
            server_file,
            app_token,
            focus_token,
            hub,
            pipeline,
            inner: Mutex::new(InnerState::new()),
            notify,
        }))
    }

    pub fn is_server_running(&self) -> bool {
        let mut st = self.inner.lock().unwrap();
        st.refresh_children();
        st.server.is_some()
    }

    pub fn is_server_active(&self) -> bool {
        let mut st = self.inner.lock().unwrap();
        st.refresh_children();
        st.server.is_some() || st.server_starting
    }

    fn current_running_state(&self) -> RunningState {
        let mut st = self.inner.lock().unwrap();
        st.refresh_children();
        RunningState {
            server: st.server.is_some(),
            starting: st.server_starting,
        }
    }

    fn emit_state_changed(&self) {
        (self.notify)(AppEvent::ServerStateChanged);
    }

    pub fn stop_server(&self) {
        let pid_opt = {
            let mut st = self.inner.lock().unwrap();
            st.stopping_server = true;
            st.refresh_children();
            if st.server.is_some() {
                st.server_logs.push_system("Đang dừng Local MCP Server...");
            }
            st.server.take().map(|mc| mc.pid)
        };

        if let Some(pid) = pid_opt {
            kill_process_tree(pid);
        }

        {
            let mut st = self.inner.lock().unwrap();
            st.server_starting = false;
            st.stopping_server = false;
        }
        self.emit_state_changed();
    }

    pub fn shutdown(&self) {
        {
            let mut st = self.inner.lock().unwrap();
            if st.quitting {
                return;
            }
            st.quitting = true;
        }
        let _ = self.pipeline.stop();
        self.stop_server();
    }

    pub fn start_server(self: &Arc<Self>) -> Result<serde_json::Value, (u16, String)> {
        let cfg = read_config_from_env_file(&self.env_file);
        if cfg.active_project.is_none() && cfg.allowed_roots.is_empty() {
            let msg = "Hãy chọn thư mục dự án trước khi bật Local MCP".to_string();
            return Err((400, msg));
        }

        {
            let mut st = self.inner.lock().unwrap();
            st.refresh_children();
            if st.server.is_some() {
                return Ok(serde_json::json!({
                    "ok": true,
                    "alreadyRunning": true,
                    "port": cfg.port
                }));
            }
            if st.server_starting {
                return Ok(serde_json::json!({
                    "ok": true,
                    "starting": true
                }));
            }
            st.server_starting = true;
            st.last_error.clear();
        }
        self.emit_state_changed();

        if !self.server_file.exists() {
            let msg = format!("Không tìm thấy file server: {}", self.server_file.display());
            let mut st = self.inner.lock().unwrap();
            st.server_starting = false;
            st.last_error = msg.clone();
            drop(st);
            self.emit_state_changed();
            return Err((500, msg));
        }

        if !is_port_free(cfg.port) {
            let reclaimed = reclaim_orphan_mcp_on_port(cfg.port);
            if !reclaimed.is_empty() {
                {
                    let mut st = self.inner.lock().unwrap();
                    st.server_logs.push_system(&format!(
                        "Đã tự dọn tiến trình Local MCP cũ (PID {:?}) trên cổng {}.",
                        reclaimed, cfg.port
                    ));
                }
                thread::sleep(Duration::from_millis(350));
            }
        }

        if !is_port_free(cfg.port) {
            let msg = format!("Cổng 127.0.0.1:{} đang bị chiếm bởi tiến trình khác.", cfg.port);
            let mut st = self.inner.lock().unwrap();
            st.server_starting = false;
            st.last_error = msg.clone();
            st.server_logs.push_system(&format!("Lỗi: {}", msg));
            drop(st);
            self.emit_state_changed();
            return Err((409, msg));
        }

        {
            let mut st = self.inner.lock().unwrap();
            st.server_logs.push_system(&format!(
                "Đang khởi động Local MCP Server tại http://127.0.0.1:{} ...",
                cfg.port
            ));
        }

        let mut cmd = Command::new("node");
        cmd.arg(&self.server_file)
            .args(["--transport", "http", "--env-file"])
            .arg(&self.env_file)
            .current_dir(&self.root_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Clear stray PORT / MCP_* env vars
        for (k, _) in std::env::vars() {
            if k == "PORT" || k.starts_with("MCP_") {
                cmd.env_remove(&k);
            }
        }
        hide_window(&mut cmd);

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("Lỗi khởi động server (kiểm tra Node.js đã cài đặt): {}", e);
                let mut st = self.inner.lock().unwrap();
                st.server_starting = false;
                st.last_error = msg.clone();
                st.server_logs.push_system(&msg);
                drop(st);
                self.emit_state_changed();
                return Err((500, msg));
            }
        };

        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let gen = {
            let mut st = self.inner.lock().unwrap();
            let g = st.next_server_gen;
            st.next_server_gen += 1;
            st.server = Some(ManagedChild {
                gen: g,
                pid,
                child,
            });
            g
        };

        if let Some(out) = stdout {
            let me = Arc::clone(self);
            thread::spawn(move || {
                let reader = BufReader::new(out);
                for line in reader.lines().map_while(Result::ok) {
                    let mut st = me.inner.lock().unwrap();
                    st.server_logs.push_line(&line);
                }
            });
        }
        if let Some(err) = stderr {
            let me = Arc::clone(self);
            thread::spawn(move || {
                let reader = BufReader::new(err);
                for line in reader.lines().map_while(Result::ok) {
                    let mut st = me.inner.lock().unwrap();
                    st.server_logs.push_line(&line);
                }
            });
        }

        // Poll /health for up to 15s
        let start = Instant::now();
        let mut healthy = false;
        while start.elapsed() < Duration::from_secs(15) {
            {
                let mut st = self.inner.lock().unwrap();
                let still_mine = st.server.as_ref().map(|m| m.gen == gen).unwrap_or(false);
                if !still_mine {
                    break;
                }
                if let Some(ref mut mc) = st.server {
                    if let Ok(Some(_)) = mc.child.try_wait() {
                        st.server = None;
                        break;
                    }
                }
            }
            if check_health(cfg.port) {
                healthy = true;
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }

        {
            let mut st = self.inner.lock().unwrap();
            st.server_starting = false;
        }

        if !healthy {
            self.stop_server();
            let msg = format!(
                "Server không phản hồi tại http://127.0.0.1:{}/health sau 15 giây.",
                cfg.port
            );
            let mut st = self.inner.lock().unwrap();
            st.last_error = msg.clone();
            st.server_logs.push_system(&format!("Lỗi: {}", msg));
            drop(st);
            self.emit_state_changed();
            return Err((500, msg));
        }

        {
            let mut st = self.inner.lock().unwrap();
            st.server_logs.push_system(&format!(
                "Local MCP Server đã sẵn sàng tại http://127.0.0.1:{}/mcp",
                cfg.port
            ));
        }
        self.emit_state_changed();

        // Watchdog thread for unexpected server exit
        {
            let me = Arc::clone(self);
            thread::spawn(move || {
                loop {
                    thread::sleep(Duration::from_millis(500));
                    let exited = {
                        let mut st = me.inner.lock().unwrap();
                        let still_mine = st.server.as_ref().map(|m| m.gen == gen).unwrap_or(false);
                        if !still_mine {
                            return;
                        }
                        if let Some(status) = st
                            .server
                            .as_mut()
                            .and_then(|m| m.child.try_wait().ok().flatten())
                        {
                            st.server = None;
                            st.server_starting = false;
                            let expected = st.stopping_server || st.quitting;
                            if !expected {
                                let code = status
                                    .code()
                                    .map(|c| c.to_string())
                                    .unwrap_or_else(|| "?".to_string());
                                let msg = format!("Local MCP Server đã dừng đột ngột (mã {}).", code);
                                st.last_error = msg.clone();
                                st.server_logs.push_system(&msg);
                            }
                            true
                        } else {
                            false
                        }
                    };

                    if exited {
                        me.emit_state_changed();
                        return;
                    }
                }
            });
        }

        Ok(serde_json::json!({
            "ok": true,
            "port": cfg.port
        }))
    }

    pub fn preferred_exe_path(&self) -> PathBuf {
        let exe_candidate = self.root_dir.join("AI-Handoff-MCP.exe");
        if exe_candidate.exists() {
            exe_candidate
        } else {
            std::env::current_exe().unwrap_or(exe_candidate)
        }
    }

    pub fn create_desktop_shortcut(&self) -> Result<String, String> {
        let target_exe = self.preferred_exe_path();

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

    fn normalize_dir_for_cache(dir: &str) -> String {
        let s = dir.trim().replace('/', "\\");
        let s = s.trim_end_matches('\\');
        if cfg!(windows) {
            s.to_lowercase()
        } else {
            s.to_string()
        }
    }

    fn get_or_scan_context(&self, working_dir: &str) -> ProjectContextSnapshot {
        let target_key = Self::normalize_dir_for_cache(working_dir);
        if let Some(existing) = {
            let st = self.inner.lock().unwrap();
            st.project_context.clone()
        } {
            if Self::normalize_dir_for_cache(&existing.project_dir) == target_key {
                return existing;
            }
        }
        self.refresh_context_cache(working_dir)
    }

    fn refresh_context_cache(&self, working_dir: &str) -> ProjectContextSnapshot {
        let snap = context::scan_project_context(Path::new(working_dir));
        let mut st = self.inner.lock().unwrap();
        st.project_context = Some(snap.clone());
        snap
    }

    fn build_state_payload(&self) -> StatePayload {
        let cfg = read_config_from_env_file(&self.env_file);
        let active_project = valid_active_project(&cfg);
        let project_required = active_project.is_none();
        let detected_sensitive = detect_sensitive_paths(&self.env_file);

        let project_context = active_project
            .as_deref()
            .map(|dir| self.get_or_scan_context(dir));

        let hub = self.hub.lock().unwrap().get_snapshot();
        let latest_checkpoint = if let Some(dir) = active_project.as_deref() {
            self.hub
                .lock()
                .unwrap()
                .get_latest_checkpoint(Some(dir))
                .or_else(|| hub.latest_checkpoint.clone())
        } else {
            hub.latest_checkpoint.clone()
        };

        let audit = read_recent_audit(&self.data_dir, 100);
        let cli = self.pipeline.snapshot();
        let channels = router::detect_channels();
        let fallback_order = cfg.fallback_order.clone();
        let autostart_enabled = autostart::is_autostart_enabled();
        let autostart_server = cfg.autostart_server;

        let mut st = self.inner.lock().unwrap();
        st.refresh_children();

        StatePayload {
            active_project,
            project_required,
            running: RunningState {
                server: st.server.is_some(),
                starting: st.server_starting,
            },
            last_error: st.last_error.clone(),
            config: cfg.to_public(),
            channels,
            fallback_order,
            autostart_enabled,
            autostart_server,
            project_context,
            latest_checkpoint,
            hub,
            audit,
            cli,
            logs: LogsPayload {
                server: st.server_logs.get_lines(),
            },
            detected_sensitive,
            env_file: self.env_file.to_string_lossy().to_string(),
        }
    }

    fn handle_request(self: &Arc<Self>, mut req: Request) {
        // 1. Reject ANY forwarding headers
        let has_fwd = has_forwarding_header(
            req.headers().iter().map(|h| h.field.as_str().as_str()),
        );
        if has_fwd {
            respond_json(
                req,
                403,
                &serde_json::json!({
                    "error": "Forbidden: forwarding headers are not allowed."
                }),
            );
            return;
        }

        let raw_url = req.url().to_string();
        let pathname = raw_url.split('?').next().unwrap_or("/");
        let method = req.method().clone();

        // 2. Serve index.html with injected per-launch token
        if method == Method::Get && pathname == "/" {
            let html = inject_token_into_html(INDEX_HTML, &self.app_token);
            let resp = Response::from_string(html)
                .with_status_code(StatusCode(200))
                .with_header(
                    Header::from_bytes("Content-Type", "text/html; charset=utf-8").unwrap(),
                )
                .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
            let _ = req.respond(resp);
            return;
        }

        // 2b. Single-instance focus endpoint authenticated by separate X-Focus-Token
        if method == Method::Post && pathname == "/api/focus" {
            let provided = req
                .headers()
                .iter()
                .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case("x-focus-token"))
                .map(|h| h.value.as_str());
            if !validate_app_token(provided, &self.focus_token) {
                respond_json(
                    req,
                    403,
                    &serde_json::json!({ "error": "Forbidden: invalid or missing X-Focus-Token." }),
                );
                return;
            }
            (self.notify)(AppEvent::FocusWindow);
            respond_json(req, 200, &serde_json::json!({ "ok": true }));
            return;
        }

        // 3. Require X-App-Token on ALL /api/* endpoints (constant-time)
        if pathname.starts_with("/api/") {
            let provided = req
                .headers()
                .iter()
                .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case("x-app-token"))
                .map(|h| h.value.as_str());
            if !validate_app_token(provided, &self.app_token) {
                respond_json(
                    req,
                    403,
                    &serde_json::json!({ "error": "Forbidden: invalid or missing X-App-Token." }),
                );
                return;
            }
        }

        // 4. GET routes
        if method == Method::Get {
            match pathname {
                "/api/ping" => {
                    respond_json(
                        req,
                        200,
                        &serde_json::json!({ "ok": true, "app": "ai-handoff-mcp-rust" }),
                    );
                }
                "/api/state" => {
                    let payload = self.build_state_payload();
                    respond_json(req, 200, &payload);
                }
                _ => {
                    respond_json(req, 404, &serde_json::json!({ "error": "Not found" }));
                }
            }
            return;
        }

        // 5. POST routes
        if method != Method::Post {
            respond_json(
                req,
                405,
                &serde_json::json!({ "error": "Method not allowed" }),
            );
            return;
        }

        let body = match read_json_body(&mut req) {
            Ok(v) => v,
            Err((code, msg)) => {
                respond_json(req, code, &serde_json::json!({ "error": msg }));
                return;
            }
        };

        match pathname {
            "/api/project/select" => self.handle_project_select(req, &body),
            "/api/server/start" => match self.start_server() {
                Ok(v) => respond_json(req, 200, &v),
                Err((code, msg)) => respond_json(req, code, &serde_json::json!({ "error": msg })),
            },
            "/api/server/stop" => {
                self.stop_server();
                {
                    let mut st = self.inner.lock().unwrap();
                    st.last_error.clear();
                }
                self.emit_state_changed();
                respond_json(req, 200, &serde_json::json!({ "ok": true }));
            }
            "/api/server/restart" => {
                self.stop_server();
                match self.start_server() {
                    Ok(v) => respond_json(req, 200, &v),
                    Err((code, msg)) => respond_json(req, code, &serde_json::json!({ "error": msg })),
                }
            }
            "/api/server/reclaim" => {
                self.stop_server();
                let cfg = read_config_from_env_file(&self.env_file);
                let reclaimed = reclaim_orphan_mcp_on_port(cfg.port);
                if !reclaimed.is_empty() {
                    let mut st = self.inner.lock().unwrap();
                    st.server_logs.push_system(&format!(
                        "Dọn cổng {}: đã tắt tiến trình Local MCP cũ (PID {:?}).",
                        cfg.port, reclaimed
                    ));
                    drop(st);
                    thread::sleep(Duration::from_millis(300));
                }
                match self.start_server() {
                    Ok(_) => {
                        let running = {
                            let mut st = self.inner.lock().unwrap();
                            st.refresh_children();
                            serde_json::json!({
                                "server": st.server.is_some(),
                                "starting": st.server_starting
                            })
                        };
                        respond_json(
                            req,
                            200,
                            &serde_json::json!({
                                "ok": true,
                                "reclaimedPids": reclaimed,
                                "running": running
                            }),
                        )
                    }
                    Err((code, msg)) => respond_json(
                        req,
                        code,
                        &serde_json::json!({
                            "error": msg,
                            "reclaimedPids": reclaimed
                        }),
                    ),
                }
            }
            "/api/data/clear" => {
                if let Err(msg) = self.hub.lock().unwrap().clear_all() {
                    respond_json(req, 500, &serde_json::json!({ "error": msg }));
                    return;
                }
                {
                    let mut st = self.inner.lock().unwrap();
                    st.server_logs.clear();
                }
                self.emit_state_changed();
                respond_json(req, 200, &serde_json::json!({ "ok": true }));
            }
            "/api/config" => self.handle_save_config(req, &body),
            "/api/keys/regenerate" => self.handle_regen_keys(req),
            "/api/pick-folder" => {
                let (tx, rx) = std::sync::mpsc::channel();
                (self.notify)(AppEvent::PickFolder { reply_tx: tx });
                match rx.recv() {
                    Ok(Some(path)) => respond_json(
                        req,
                        200,
                        &serde_json::json!({
                            "cancelled": false,
                            "path": path.to_string_lossy().to_string()
                        }),
                    ),
                    _ => respond_json(
                        req,
                        200,
                        &serde_json::json!({
                            "cancelled": true,
                            "path": serde_json::Value::Null
                        }),
                    ),
                }
            }
            "/api/pick-images" => {
                let (tx, rx) = std::sync::mpsc::channel();
                (self.notify)(AppEvent::PickImages { reply_tx: tx });
                match rx.recv() {
                    Ok(paths) if !paths.is_empty() => {
                        let list: Vec<String> = paths
                            .into_iter()
                            .map(|p| p.to_string_lossy().to_string())
                            .collect();
                        respond_json(
                            req,
                            200,
                            &serde_json::json!({
                                "cancelled": false,
                                "paths": list
                            }),
                        )
                    }
                    _ => respond_json(
                        req,
                        200,
                        &serde_json::json!({
                            "cancelled": true,
                            "paths": []
                        }),
                    ),
                }
            }
            "/api/channels/refresh" => {
                let tools = self.pipeline.refresh_tools();
                let channels = router::refresh_channels();
                respond_json(
                    req,
                    200,
                    &serde_json::json!({
                        "ok": true,
                        "channels": channels,
                        "tools": tools
                    }),
                );
            }
            "/api/fallback-order" => {
                let raw_order = match body.get("order") {
                    Some(serde_json::Value::Array(arr)) => {
                        let parts: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
                        Some(parts.join(","))
                    }
                    Some(serde_json::Value::String(s)) => Some(s.clone()),
                    _ => None,
                };
                let parsed = router::parse_fallback_order(raw_order.as_deref());
                let mut current = read_config_from_env_file(&self.env_file);
                current.fallback_order = parsed.clone();
                if let Err(msg) = write_env_config(&self.env_file, &current, false) {
                    respond_json(req, 500, &serde_json::json!({ "error": msg }));
                    return;
                }
                respond_json(
                    req,
                    200,
                    &serde_json::json!({
                        "ok": true,
                        "fallbackOrder": parsed
                    }),
                );
            }
            "/api/autostart" => {
                let enabled = body
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let exe_path = self.preferred_exe_path();
                if let Err(msg) = autostart::set_autostart(&exe_path, enabled) {
                    respond_json(req, 500, &serde_json::json!({ "error": msg }));
                    return;
                }
                let mut current = read_config_from_env_file(&self.env_file);
                current.autostart_initialized = true;
                let _ = write_env_config(&self.env_file, &current, false);
                let actual = autostart::is_autostart_enabled();
                respond_json(
                    req,
                    200,
                    &serde_json::json!({
                        "ok": true,
                        "autostartEnabled": actual
                    }),
                );
            }
            "/api/context/refresh" => {
                let cfg = read_config_from_env_file(&self.env_file);
                let requested = body
                    .get("workingDir")
                    .or_else(|| body.get("path"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let Some(wd) = requested.or_else(|| valid_active_project(&cfg)) else {
                    respond_json(
                        req,
                        400,
                        &serde_json::json!({
                            "error": "Hãy chọn thư mục dự án trước khi quét ngữ cảnh."
                        }),
                    );
                    return;
                };
                let project_context = self.refresh_context_cache(&wd);
                let latest_checkpoint = self
                    .hub
                    .lock()
                    .unwrap()
                    .get_latest_checkpoint(Some(&wd));
                respond_json(
                    req,
                    200,
                    &serde_json::json!({
                        "ok": true,
                        "projectContext": project_context,
                        "latestCheckpoint": latest_checkpoint
                    }),
                );
            }
            "/api/handoff/switch" => self.handle_handoff_switch(req, &body),
            "/api/hub/brief" => {
                let title = body.get("title").and_then(|v| v.as_str()).map(String::from);
                let goal = body.get("goal").and_then(|v| v.as_str()).map(String::from);
                let rules = body.get("rules").and_then(|v| v.as_str()).map(String::from);
                let updated_by = body
                    .get("updatedBy")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                match self.hub.lock().unwrap().set_brief(title, goal, rules, updated_by) {
                    Ok(brief) => {
                        respond_json(req, 200, &serde_json::json!({ "ok": true, "brief": brief }))
                    }
                    Err(msg) => respond_json(req, 400, &serde_json::json!({ "error": msg })),
                }
            }
            "/api/hub/task" => {
                let title = body
                    .get("title")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let from_ai = body.get("fromAi").and_then(|v| v.as_str()).map(String::from);
                let to_ai = body.get("toAi").and_then(|v| v.as_str()).map(String::from);
                let summary_done = body
                    .get("summaryDone")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let next_steps = body
                    .get("nextSteps")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let open_questions = body
                    .get("openQuestions")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let priority = body
                    .get("priority")
                    .and_then(|v| v.as_str())
                    .map(String::from);
                let files_changed = match body.get("filesChanged") {
                    Some(serde_json::Value::Array(arr)) => arr
                        .iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect(),
                    Some(serde_json::Value::String(s)) => s
                        .split(|c| c == ',' || c == '\n' || c == '\r')
                        .map(|p| p.trim().to_string())
                        .filter(|p| !p.is_empty())
                        .collect(),
                    _ => Vec::new(),
                };
                match self.hub.lock().unwrap().create_task(CreateTaskInput {
                    title,
                    from_ai,
                    to_ai,
                    summary_done,
                    files_changed,
                    next_steps,
                    open_questions,
                    priority,
                }) {
                    Ok(task) => {
                        respond_json(req, 200, &serde_json::json!({ "ok": true, "task": task }))
                    }
                    Err(msg) => respond_json(req, 400, &serde_json::json!({ "error": msg })),
                }
            }
            "/api/hub/note" => {
                let key = body.get("key").and_then(|v| v.as_str()).unwrap_or("");
                let content = body.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let author = body.get("author").and_then(|v| v.as_str());
                match self.hub.lock().unwrap().save_note(key, content, author) {
                    Ok(note) => {
                        respond_json(req, 200, &serde_json::json!({ "ok": true, "note": note }))
                    }
                    Err(msg) => respond_json(req, 400, &serde_json::json!({ "error": msg })),
                }
            }
            "/api/cli/refresh" => {
                let tools = self.pipeline.refresh_tools();
                respond_json(req, 200, &serde_json::json!({ "ok": true, "tools": tools }));
            }
            "/api/pipeline/start" => {
                let parsed: StartPipelineRequest = match serde_json::from_value(body) {
                    Ok(v) => v,
                    Err(e) => {
                        respond_json(
                            req,
                            400,
                            &serde_json::json!({
                                "error": format!("Dữ liệu pipeline không hợp lệ: {}", e)
                            }),
                        );
                        return;
                    }
                };
                let cfg = read_config_from_env_file(&self.env_file);
                match self
                    .pipeline
                    .start(parsed, &cfg.allowed_roots, &cfg.denied_paths)
                {
                    Ok(pipeline) => respond_json(
                        req,
                        200,
                        &serde_json::json!({ "ok": true, "pipeline": pipeline }),
                    ),
                    Err((code, msg)) => {
                        respond_json(req, code, &serde_json::json!({ "error": msg }))
                    }
                }
            }
            "/api/pipeline/stop" => {
                let pipeline = self.pipeline.stop();
                respond_json(
                    req,
                    200,
                    &serde_json::json!({ "ok": true, "pipeline": pipeline }),
                );
            }
            "/api/pipeline/clear" => match self.pipeline.clear() {
                Ok(pipeline) => respond_json(
                    req,
                    200,
                    &serde_json::json!({ "ok": true, "pipeline": pipeline }),
                ),
                Err((code, msg)) => {
                    respond_json(req, code, &serde_json::json!({ "error": msg }))
                }
            },
            "/api/shortcut" => match self.create_desktop_shortcut() {
                Ok(path) => {
                    respond_json(req, 200, &serde_json::json!({ "ok": true, "path": path }))
                }
                Err(msg) => respond_json(req, 500, &serde_json::json!({ "error": msg })),
            },
            "/api/quit" => {
                respond_json(req, 200, &serde_json::json!({ "ok": true }));
                let me = Arc::clone(self);
                thread::spawn(move || {
                    thread::sleep(Duration::from_millis(80));
                    (me.notify)(AppEvent::Quit);
                });
            }
            _ => {
                respond_json(req, 404, &serde_json::json!({ "error": "Not found" }));
            }
        }
    }

    fn handle_project_select(self: &Arc<Self>, req: Request, body: &serde_json::Value) {
        let raw_path = body
            .get("path")
            .and_then(|v| v.as_str())
            .map(strip_quotes)
            .unwrap_or_default();
        if raw_path.trim().is_empty() {
            respond_json(
                req,
                400,
                &serde_json::json!({ "error": "Vui lòng chọn đường dẫn thư mục dự án." }),
            );
            return;
        }

        let target = Path::new(raw_path.trim());
        if !target.exists() || !target.is_dir() {
            respond_json(
                req,
                400,
                &serde_json::json!({ "error": "Thư mục dự án không tồn tại hoặc không hợp lệ." }),
            );
            return;
        }

        let mut cfg = read_config_from_env_file(&self.env_file);
        let env_file_str = self.env_file.to_string_lossy().to_string();
        let mut deny_check = vec![env_file_str];
        deny_check.extend(cfg.denied_paths.clone());
        let deny_list = unique_paths(deny_check);

        if is_path_denied(target, &deny_list) {
            respond_json(
                req,
                403,
                &serde_json::json!({
                    "error": "Không thể chọn thư mục nhạy cảm nằm trong danh sách bảo mật (MCP_DENY_PATHS)."
                }),
            );
            return;
        }

        let clean_project = canonical_clean_dir(target);
        cfg.active_project = Some(clean_project.clone());
        let mut roots = vec![clean_project.clone()];
        roots.extend(cfg.allowed_roots);
        cfg.allowed_roots = unique_paths(roots);
        cfg.denied_paths = deny_list;

        if let Err(msg) = write_env_config(&self.env_file, &cfg, false) {
            respond_json(req, 500, &serde_json::json!({ "error": msg }));
            return;
        }

        let project_context = self.refresh_context_cache(&clean_project);

        // Automatically start (or restart if already running) the Local MCP Server
        if self.is_server_running() {
            self.stop_server();
        }
        let server_error = match self.start_server() {
            Ok(_) => None,
            Err((_, err)) => Some(err),
        };
        let running = self.current_running_state();

        let mut resp = serde_json::json!({
            "ok": true,
            "activeProject": clean_project,
            "projectRequired": false,
            "projectContext": project_context,
            "running": running,
        });
        if let Some(err) = server_error {
            resp["serverError"] = serde_json::Value::String(err);
        }
        respond_json(req, 200, &resp);
    }

    fn handle_save_config(self: &Arc<Self>, req: Request, body: &serde_json::Value) {
        let current = read_config_from_env_file(&self.env_file);

        let port: u16 = match body.get("port") {
            Some(v) => {
                let n = v.as_i64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
                match n {
                    Some(p) if (1..=65535).contains(&p) => p as u16,
                    _ => {
                        respond_json(
                            req,
                            400,
                            &serde_json::json!({
                                "error": "Cổng (port) phải là số nguyên từ 1 đến 65535."
                            }),
                        );
                        return;
                    }
                }
            }
            None => current.port,
        };

        let command_timeout: u64 = match body.get("commandTimeout") {
            Some(v) => {
                let n = v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
                match n {
                    Some(t) if t.is_finite() && t >= 1000.0 => t.round() as u64,
                    _ => {
                        respond_json(
                            req,
                            400,
                            &serde_json::json!({ "error": "commandTimeout phải >= 1000 ms." }),
                        );
                        return;
                    }
                }
            }
            None => {
                if current.command_timeout > 0 {
                    current.command_timeout
                } else {
                    DEFAULT_COMMAND_TIMEOUT
                }
            }
        };

        let max_output: u64 = match body.get("maxOutput") {
            Some(v) => {
                let n = v.as_f64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()));
                match n {
                    Some(m) if m.is_finite() && m >= 1024.0 => m.round() as u64,
                    _ => {
                        respond_json(
                            req,
                            400,
                            &serde_json::json!({ "error": "maxOutput phải >= 1024 bytes." }),
                        );
                        return;
                    }
                }
            }
            None => {
                if current.max_output > 0 {
                    current.max_output
                } else {
                    DEFAULT_MAX_OUTPUT
                }
            }
        };

        let active_project = match body.get("activeProject") {
            Some(serde_json::Value::String(s)) => {
                let cleaned = strip_quotes(s);
                if cleaned.is_empty() {
                    None
                } else {
                    Some(cleaned)
                }
            }
            Some(serde_json::Value::Null) => None,
            _ => current.active_project.clone(),
        };

        let allowed_roots = match body.get("allowedRoots") {
            Some(serde_json::Value::Array(arr)) => {
                let list: Vec<String> = arr
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .filter(|s| !s.is_empty())
                    .collect();
                let mut uniq = unique_paths(list);
                if let Some(ref ap) = active_project {
                    let mut combined = vec![ap.clone()];
                    combined.extend(uniq);
                    uniq = unique_paths(combined);
                }
                uniq
            }
            Some(_) => {
                respond_json(
                    req,
                    400,
                    &serde_json::json!({ "error": "allowedRoots phải là mảng đường dẫn." }),
                );
                return;
            }
            None => current.allowed_roots.clone(),
        };

        let env_file_str = self.env_file.to_string_lossy().to_string();
        let denied_paths = match body.get("deniedPaths") {
            Some(serde_json::Value::Array(arr)) => {
                let mut list = vec![env_file_str];
                for v in arr {
                    if let Some(s) = v.as_str() {
                        let t = s.trim();
                        if !t.is_empty() {
                            list.push(t.to_string());
                        }
                    }
                }
                unique_paths(list)
            }
            Some(_) => {
                respond_json(
                    req,
                    400,
                    &serde_json::json!({ "error": "deniedPaths phải là mảng đường dẫn." }),
                );
                return;
            }
            None => {
                let mut list = vec![env_file_str];
                list.extend(current.denied_paths.clone());
                unique_paths(list)
            }
        };

        let shell_enabled = body
            .get("shellEnabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(current.shell_enabled);

        let next_cfg = EnvConfig {
            port,
            active_project,
            allowed_roots,
            denied_paths,
            shell_enabled,
            command_timeout,
            max_output,
            api_key: if current.api_key.is_empty() {
                generate_key()
            } else {
                current.api_key
            },
            data_dir_env: current.data_dir_env,
            fallback_order: match body.get("fallbackOrder") {
                Some(serde_json::Value::Array(arr)) => {
                    let parts: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
                    router::parse_fallback_order(Some(&parts.join(",")))
                }
                Some(serde_json::Value::String(s)) => router::parse_fallback_order(Some(s)),
                _ => current.fallback_order,
            },
            autostart_server: body
                .get("autostartServer")
                .and_then(|v| v.as_bool())
                .unwrap_or(current.autostart_server),
            autostart_initialized: current.autostart_initialized,
        };

        let backup_path = match write_env_config(&self.env_file, &next_cfg, true) {
            Ok(bp) => bp,
            Err(msg) => {
                respond_json(req, 500, &serde_json::json!({ "error": msg }));
                return;
            }
        };

        let restart = body
            .get("restart")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut restarted = false;
        if restart && self.is_server_running() {
            self.stop_server();
            if let Err((code, msg)) = self.start_server() {
                respond_json(req, code, &serde_json::json!({ "error": msg }));
                return;
            }
            restarted = true;
        }

        let public_cfg = read_config_from_env_file(&self.env_file).to_public();
        respond_json(
            req,
            200,
            &serde_json::json!({
                "ok": true,
                "config": public_cfg,
                "backupPath": backup_path,
                "restarted": restarted
            }),
        );
    }

    fn route_handoff_packet(
        &self,
        req: Request,
        cfg: &EnvConfig,
        to_ai: &str,
        working_dir: &str,
        instruction_label: &str,
        prompt: &str,
        task_id: Option<u64>,
        auto_approve: bool,
        order: &[String],
    ) {
        let channels = router::detect_channels();
        let Some(target_channel) = channels.iter().find(|c| c.id == to_ai) else {
            respond_json(
                req,
                500,
                &serde_json::json!({
                    "error": format!("Không tìm thấy cấu hình kênh cho {}", to_ai)
                }),
            );
            return;
        };

        let make_resp = |ok: bool,
                         used: serde_json::Value,
                         attempts: &Vec<serde_json::Value>,
                         message: String,
                         pipeline_started: bool| {
            serde_json::json!({
                "ok": ok,
                "usedChannel": used,
                "attempts": attempts,
                "taskId": task_id,
                "prompt": prompt,
                "message": message,
                "pipelineStarted": pipeline_started
            })
        };

        let mut attempts: Vec<serde_json::Value> = Vec::new();
        for ch_name in order {
            match ch_name.as_str() {
                "app" => {
                    if !target_channel.app.available {
                        attempts.push(serde_json::json!({
                            "channel": "app",
                            "ok": false,
                            "reason": "không có trên máy"
                        }));
                        continue;
                    }
                    let Some(target) = target_channel.app.target.as_deref() else {
                        attempts.push(serde_json::json!({
                            "channel": "app",
                            "ok": false,
                            "reason": "thiếu target"
                        }));
                        continue;
                    };
                    if let Err(err) = router::copy_to_clipboard(prompt) {
                        attempts.push(serde_json::json!({
                            "channel": "app",
                            "ok": false,
                            "reason": format!("lỗi clipboard: {}", err)
                        }));
                        continue;
                    }
                    match router::launch_app_target(target) {
                        Ok(()) => {
                            attempts.push(serde_json::json!({
                                "channel": "app",
                                "ok": true,
                                "reason": "đã mở"
                            }));
                            let msg = format!(
                                "Đã mở {} & chép sẵn lời nhắn bàn giao — bấm Ctrl+V + Enter",
                                target_channel.app.label
                            );
                            respond_json(
                                req,
                                200,
                                &make_resp(true, serde_json::json!("app"), &attempts, msg, false),
                            );
                            return;
                        }
                        Err(err) => {
                            attempts.push(serde_json::json!({
                                "channel": "app",
                                "ok": false,
                                "reason": err
                            }));
                        }
                    }
                }
                "cli" => {
                    if !target_channel.cli.available {
                        attempts.push(serde_json::json!({
                            "channel": "cli",
                            "ok": false,
                            "reason": "chưa cài CLI"
                        }));
                        continue;
                    }
                    let cli_ai = if to_ai == "chatgpt" {
                        "codex".to_string()
                    } else {
                        to_ai.to_string()
                    };
                    let start_req = StartPipelineRequest {
                        working_dir: working_dir.to_string(),
                        goal: prompt.to_string(),
                        steps: vec![PipelineStepInput {
                            ai: cli_ai,
                            instruction: instruction_label.to_string(),
                        }],
                        max_steps: Some(1),
                        step_timeout_sec: None,
                        auto_approve: Some(auto_approve),
                    };
                    match self
                        .pipeline
                        .start(start_req, &cfg.allowed_roots, &cfg.denied_paths)
                    {
                        Ok(_) => {
                            attempts.push(serde_json::json!({
                                "channel": "cli",
                                "ok": true,
                                "reason": "đã chạy"
                            }));
                            let msg = if attempts.len() > 1 {
                                format!(
                                    "Không mở được App — đã chuyển sang chạy ngầm {}.",
                                    target_channel.cli.label
                                )
                            } else {
                                format!("Đang chạy ngầm {}...", target_channel.cli.label)
                            };
                            respond_json(
                                req,
                                200,
                                &make_resp(true, serde_json::json!("cli"), &attempts, msg, true),
                            );
                            return;
                        }
                        Err((_, err)) => {
                            attempts.push(serde_json::json!({
                                "channel": "cli",
                                "ok": false,
                                "reason": err
                            }));
                        }
                    }
                }
                _ => {}
            }
        }

        let _ = router::copy_to_clipboard(prompt);
        respond_json(
            req,
            200,
            &make_resp(
                false,
                serde_json::Value::Null,
                &attempts,
                "Không mở được App hoặc CLI — đã chép sẵn lời nhắn vào clipboard để bạn dán thủ công.".to_string(),
                false,
            ),
        );
    }

    fn handle_handoff_switch(self: &Arc<Self>, req: Request, body: &serde_json::Value) {
        let cfg = read_config_from_env_file(&self.env_file);
        let Some(working_dir) = valid_active_project(&cfg) else {
            respond_json(
                req,
                400,
                &serde_json::json!({
                    "error": "Hãy chọn thư mục dự án trước khi chuyển tiếp."
                }),
            );
            return;
        };

        let target_ai = body
            .get("targetAi")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if !matches!(target_ai.as_str(), "claude" | "chatgpt" | "gemini") {
            respond_json(
                req,
                400,
                &serde_json::json!({ "error": "targetAi phải là claude, chatgpt hoặc gemini." }),
            );
            return;
        }

        let mode = body
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("review")
            .trim()
            .to_lowercase();
        let mode_label = match mode.as_str() {
            "continue" => "Làm tiếp công việc",
            "improve" => "Tối ưu & cải thiện",
            _ => "Review dự án",
        };

        // Accept `instruction` (preferred) or `note` (alias)
        let instruction = body
            .get("instruction")
            .or_else(|| body.get("note"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();

        let image_paths: Vec<String> = match body.get("imagePaths") {
            Some(serde_json::Value::Array(arr)) => arr
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|s| !s.is_empty())
                .collect(),
            _ => Vec::new(),
        };

        let auto_approve = body
            .get("autoApprove")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let raw_order = match body.get("order") {
            Some(serde_json::Value::Array(arr)) => {
                let parts: Vec<&str> = arr.iter().filter_map(|v| v.as_str()).collect();
                Some(parts.join(","))
            }
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            _ => None,
        };
        let order = router::parse_request_order(raw_order.as_deref(), &cfg.fallback_order);

        let snapshot = self.refresh_context_cache(&working_dir);
        let latest_cp = self
            .hub
            .lock()
            .unwrap()
            .get_latest_checkpoint(Some(&working_dir));

        let empty_vec: Vec<String> = Vec::new();
        let prompt = context::build_switch_prompt(
            &target_ai,
            &mode,
            "mcp",
            &snapshot,
            latest_cp.as_ref().map(|c| c.summary.as_str()),
            latest_cp.as_ref().map(|c| c.ai.as_str()),
            latest_cp
                .as_ref()
                .map(|c| c.decisions.as_slice())
                .unwrap_or(&empty_vec),
            latest_cp
                .as_ref()
                .map(|c| c.open_issues.as_slice())
                .unwrap_or(&empty_vec),
            latest_cp
                .as_ref()
                .map(|c| c.next_focus.as_str())
                .filter(|s| !s.trim().is_empty()),
            &instruction,
            &image_paths,
        );

        let from_ai = latest_cp
            .as_ref()
            .map(|c| c.ai.trim().to_lowercase())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "user".to_string());

        let folder_name = Path::new(&working_dir)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&working_dir);
        let note_part: String = instruction.chars().take(48).collect();
        let task_title = if note_part.is_empty() {
            format!("[{}] {}", mode_label, folder_name)
        } else {
            format!("[{}] {} — {}", mode_label, folder_name, note_part)
        };

        let summary_done = latest_cp
            .as_ref()
            .map(|c| c.summary.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if instruction.is_empty() {
                    format!("Auto-context ({} file)", snapshot.changed_files.len())
                } else {
                    instruction.clone()
                }
            });

        let mut files_for_task: Vec<String> = snapshot
            .changed_files
            .iter()
            .take(15)
            .map(|f| f.path.clone())
            .collect();
        files_for_task.extend(image_paths);

        let task_id = self
            .hub
            .lock()
            .unwrap()
            .create_task(CreateTaskInput {
                title: task_title,
                from_ai: Some(from_ai),
                to_ai: Some(target_ai.clone()),
                summary_done: Some(summary_done),
                files_changed: files_for_task,
                next_steps: Some(if instruction.is_empty() {
                    mode_label.to_string()
                } else {
                    instruction.clone()
                }),
                open_questions: None,
                priority: Some("normal".to_string()),
            })
            .ok()
            .map(|t| t.id);

        let cli_instruction = if instruction.is_empty() {
            mode_label
        } else {
            &instruction
        };

        self.route_handoff_packet(
            req,
            &cfg,
            &target_ai,
            &working_dir,
            cli_instruction,
            &prompt,
            task_id,
            auto_approve,
            &order,
        );
    }

    fn handle_regen_keys(self: &Arc<Self>, req: Request) {
        let mut current = read_config_from_env_file(&self.env_file);
        current.api_key = generate_key();
        if let Err(msg) = write_env_config(&self.env_file, &current, true) {
            respond_json(req, 500, &serde_json::json!({ "error": msg }));
            return;
        }

        let mut restarted = false;
        if self.is_server_running() {
            self.stop_server();
            if let Err((code, msg)) = self.start_server() {
                respond_json(req, code, &serde_json::json!({ "error": msg }));
                return;
            }
            restarted = true;
        }

        respond_json(
            req,
            200,
            &serde_json::json!({
                "ok": true,
                "apiKey": current.api_key,
                "restarted": restarted
            }),
        );
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.pipeline.stop();
        if let Ok(mut st) = self.inner.lock() {
            if let Some(mc) = st.server.take() {
                kill_process_tree(mc.pid);
            }
        }
    }
}

fn read_json_body(req: &mut Request) -> Result<serde_json::Value, (u16, String)> {
    let mut buf = Vec::new();
    let mut limited = req.as_reader().take(MAX_BODY_BYTES + 1);
    limited
        .read_to_end(&mut buf)
        .map_err(|e| (400, format!("Failed to read body: {}", e)))?;
    if buf.len() as u64 > MAX_BODY_BYTES {
        return Err((413, "Request body too large".to_string()));
    }
    if buf.is_empty() {
        return Ok(serde_json::json!({}));
    }
    let text = String::from_utf8_lossy(&buf);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(serde_json::json!({}));
    }
    let parsed: serde_json::Value =
        serde_json::from_str(trimmed).map_err(|_| (400, "Invalid JSON body".to_string()))?;
    if !parsed.is_object() {
        return Err((400, "JSON body must be an object".to_string()));
    }
    Ok(parsed)
}

fn respond_json<T: Serialize>(req: Request, status: u16, payload: &T) {
    let body = serde_json::to_string(payload).unwrap_or_else(|_| "{}".to_string());
    let resp = Response::from_string(body)
        .with_status_code(StatusCode(status))
        .with_header(
            Header::from_bytes("Content-Type", "application/json; charset=utf-8").unwrap(),
        )
        .with_header(Header::from_bytes("Cache-Control", "no-store").unwrap());
    let _ = req.respond(resp);
}

pub fn start_http_server(backend: Arc<Backend>) -> Result<u16, String> {
    let server = Server::http("127.0.0.1:0")
        .map_err(|e| format!("Không thể mở HTTP server nội bộ: {}", e))?;
    let port = server
        .server_addr()
        .to_ip()
        .map(|addr| addr.port())
        .ok_or_else(|| "Không xác định được cổng HTTP nội bộ.".to_string())?;

    thread::spawn(move || {
        for req in server.incoming_requests() {
            let me = Arc::clone(&backend);
            thread::spawn(move || {
                me.handle_request(req);
            });
        }
    });

    Ok(port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inject_token_inserts_before_head_close() {
        let html = "<html><head><title>Test</title></head><body></body></html>";
        let out = inject_token_into_html(html, "abc_123");
        assert!(out.contains("window.__APP_TOKEN__ = \"abc_123\";"));
        let tok_pos = out.find("window.__APP_TOKEN__").unwrap();
        let head_pos = out.find("</head>").unwrap();
        assert!(tok_pos < head_pos);
    }

    #[test]
    fn valid_active_project_requires_existing_dir() {
        let mut cfg = EnvConfig {
            port: 8123,
            active_project: None,
            allowed_roots: vec![],
            denied_paths: vec![],
            shell_enabled: true,
            command_timeout: 30_000,
            max_output: 1_048_576,
            api_key: "k".to_string(),
            data_dir_env: String::new(),
            fallback_order: vec!["app".to_string(), "cli".to_string()],
            autostart_server: true,
            autostart_initialized: false,
        };
        assert!(valid_active_project(&cfg).is_none());

        cfg.active_project = Some(r"C:\definitely_nonexistent_dir_v4_xyz".to_string());
        assert!(valid_active_project(&cfg).is_none());

        let tmp = std::env::temp_dir().to_string_lossy().to_string();
        cfg.active_project = Some(tmp.clone());
        assert_eq!(valid_active_project(&cfg), Some(tmp));
    }
}
