//! Local HTTP API behind the app's window. Reachable only from this computer, and only with the
//! key that is placed in the page at every launch.

use super::{internal, valid_active_project, ApiError, ApiResult, AppEvent, Backend, PendingOpenTask};
use crate::access;
use crate::autostart;
use crate::connect::{self, Folders};
use crate::env_config::{
    canonical_clean_dir, generate_key, has_forwarding_header, strip_quotes, unique_paths,
    validate_app_token, EnvConfig,
};
use crate::hub::{CreateTaskInput, Ending};
use crate::messages::localize;
use crate::pipeline::StartPipelineRequest;
use crate::project::{folder_name, is_same_or_inside, same_project};
use crate::router;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Serialize;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use tiny_http::{Header, Method, Request, Response, Server};

const MAX_BODY_BYTES: u64 = 2 * 1024 * 1024;
// One base64 image plus JSON and the project path. All other routes keep their usual limit.
const MAX_PASTE_BODY: u64 = access::MAX_IMAGE_BYTES.div_ceil(3) * 4 + 64 * 1024;
const INDEX_HTML: &str = include_str!("../../ui/index.html");

pub fn start_http_server(backend: Arc<Backend>) -> Result<u16, String> {
    let server =
        Server::http("127.0.0.1:0").map_err(|e| format!("Không thể mở HTTP server nội bộ: {}", e))?;
    let port = server
        .server_addr()
        .to_ip()
        .map(|addr| addr.port())
        .ok_or_else(|| "Không xác định được cổng HTTP nội bộ.".to_string())?;

    thread::spawn(move || {
        for req in server.incoming_requests() {
            let me = Arc::clone(&backend);
            thread::spawn(move || me.handle_request(req));
        }
    });
    Ok(port)
}

fn respond(req: Request, status: u16, content_type: &str, body: String) {
    let mut response = Response::from_string(body).with_status_code(status);
    for (name, value) in [("Content-Type", content_type), ("Cache-Control", "no-store"), ("X-Frame-Options", "DENY")] {
        response = response.with_header(Header::from_bytes(name, value).expect("static header"));
    }
    let _ = req.respond(response);
}

fn respond_json<T: Serialize>(req: Request, result: Result<T, ApiError>) {
    let (status, body) = match result {
        Ok(value) => (200, serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string())),
        Err((status, message)) => (status, json!({ "error": message }).to_string()),
    };
    respond(req, status, "application/json; charset=utf-8", body);
}

fn header<'a>(req: &'a Request, name: &str) -> Option<&'a str> {
    let found = req.headers().iter().find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name));
    found.map(|h| h.value.as_str())
}

/// A website can point its own domain at 127.0.0.1. Its requests carry that domain here, and must
/// not receive the page with the key in it.
fn is_loopback_host(host: Option<&str>) -> bool {
    let host = host.unwrap_or("").trim();
    let name = match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    };
    matches!(name, "127.0.0.1" | "localhost")
}

fn inject_token_into_html(html: &str, token: &str) -> String {
    let script = format!("<script>window.__APP_TOKEN__ = {};</script>\n", Value::from(token));
    let at = html.find("</head>").or_else(|| html.find("<script")).unwrap_or(0);
    format!("{}{}{}", &html[..at], script, &html[at..])
}

fn read_json_body(req: &mut Request, limit: u64) -> ApiResult {
    let mut buf = Vec::new();
    req.as_reader()
        .take(limit + 1)
        .read_to_end(&mut buf)
        .map_err(|e| (400, format!("Failed to read body: {}", e)))?;
    if buf.len() as u64 > limit {
        return Err((413, "Request body too large".to_string()));
    }
    let text = String::from_utf8_lossy(&buf);
    if text.trim().is_empty() {
        return Ok(json!({}));
    }
    let parsed: Value = serde_json::from_str(&text).map_err(|_| (400, "Invalid JSON body".to_string()))?;
    if !parsed.is_object() {
        return Err((400, "JSON body must be an object".to_string()));
    }
    Ok(parsed)
}

// -- Reading request fields -------------------------------------------------

pub(super) fn text<'a>(body: &'a Value, key: &str) -> &'a str {
    body.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

pub(super) fn flag(body: &Value, key: &str) -> Option<bool> {
    body.get(key).and_then(Value::as_bool)
}

/// Strings of an array field, or `None` when the field is absent.
pub(super) fn list(body: &Value, key: &str) -> Result<Option<Vec<String>>, ApiError> {
    match body.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(items)) => {
            let strings = items.iter().filter_map(Value::as_str).map(|s| s.trim().to_string());
            Ok(Some(strings.filter(|s| !s.is_empty()).collect()))
        }
        Some(_) => Err((400, format!("{} phải là một danh sách.", key))),
    }
}

/// Channel order given as a list or as text.
pub(super) fn order(body: &Value) -> Option<String> {
    match body.get("order").or_else(|| body.get("fallbackOrder")) {
        Some(Value::Array(items)) => Some(items.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(",")),
        Some(Value::String(s)) => Some(s.clone()),
        _ => None,
    }
}

fn whole_number(body: &Value, key: &str, min: u64, max: u64, message: &str) -> Result<Option<u64>, ApiError> {
    let Some(value) = body.get(key) else {
        return Ok(None);
    };
    let number = value.as_f64().or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()));
    match number {
        Some(n) if n.is_finite() && n.round() >= min as f64 && n.round() <= max as f64 => Ok(Some(n.round() as u64)),
        _ => Err((400, message.to_string())),
    }
}

impl Backend {
    fn handle_request(self: &Arc<Self>, mut req: Request) {
        let forwarded = has_forwarding_header(req.headers().iter().map(|h| h.field.as_str().as_str()));
        if forwarded || !is_loopback_host(header(&req, "host")) {
            return respond_json::<Value>(req, Err((403, "Forbidden: this app only answers this computer.".to_string())));
        }
        let path = req.url().split('?').next().unwrap_or("/").to_string();
        let method = req.method().clone();

        if method == Method::Get && path == "/" {
            let page = inject_token_into_html(INDEX_HTML, &self.app_token);
            return respond(req, 200, "text/html; charset=utf-8", page);
        }
        // A second launch asks the running app to show its window, with a key from the data folder.
        if method == Method::Post && path == "/api/focus" {
            if !validate_app_token(header(&req, "x-focus-token"), &self.focus_token) {
                return respond_json::<Value>(req, Err((403, "Forbidden: invalid or missing X-Focus-Token.".to_string())));
            }
            (self.notify)(AppEvent::FocusWindow);
            return respond_json(req, Ok(json!({ "ok": true })));
        }
        // Toast click callback: accept X-Focus-Token (from toast helper) or X-App-Token (from UI/tests).
        if method == Method::Post && path == "/api/notify/open" {
            let valid_focus = validate_app_token(header(&req, "x-focus-token"), &self.focus_token);
            let valid_app = validate_app_token(header(&req, "x-app-token"), &self.app_token);
            if !valid_focus && !valid_app {
                return respond_json::<Value>(
                    req,
                    Err((403, "Forbidden: invalid or missing X-Focus-Token or X-App-Token.".to_string())),
                );
            }
            let result = read_json_body(&mut req, MAX_BODY_BYTES).and_then(|body| self.notify_open(&body));
            return respond_json(req, result);
        }
        if path.starts_with("/api/") && !validate_app_token(header(&req, "x-app-token"), &self.app_token) {
            return respond_json::<Value>(req, Err((403, "Forbidden: invalid or missing X-App-Token.".to_string())));
        }

        match (method, path.as_str()) {
            (Method::Get, "/api/ping") => respond_json(req, Ok(json!({ "ok": true, "app": "ai-handoff-mcp-rust" }))),
            (Method::Get, "/api/state") => respond_json(req, self.in_language(self.state())),
            (Method::Get, "/api/connections") => respond_json(req, self.in_language(self.connections())),
            (Method::Get, "/api/hub/unassigned") => {
                let records = self.hub.unassigned_records().map_err(internal);
                respond_json(req, self.in_language(records.map(|records| json!({ "records": records }))));
            }
            (Method::Post, path) => {
                let limit = if path == "/api/images/paste" { MAX_PASTE_BODY } else { MAX_BODY_BYTES };
                let result = read_json_body(&mut req, limit).and_then(|body| self.post(path, &body));
                respond_json(req, self.in_language(result));
            }
            (Method::Get, _) => respond_json::<Value>(req, Err((404, "Not found".to_string()))),
            _ => respond_json::<Value>(req, Err((405, "Method not allowed".to_string()))),
        }
    }

    /// The reason of a refusal, in the language of the window.
    fn in_language<T>(&self, result: Result<T, ApiError>) -> Result<T, ApiError> {
        result.map_err(|(status, message)| (status, localize(&self.current_language(), &message)))
    }

    fn post(self: &Arc<Self>, path: &str, body: &Value) -> ApiResult {
        match path {
            "/api/project/select" => self.select_project(text(body, "path")),
            "/api/server/start" => self.start_server(),
            "/api/server/stop" => {
                self.stop_server();
                self.lock().last_error.clear();
                Ok(json!({ "ok": true }))
            }
            "/api/server/restart" => {
                self.stop_server();
                self.start_server()
            }
            "/api/config" => self.save_config(body),
            "/api/keys/regenerate" => self.regenerate_key(),
            "/api/connections/connect" => self.connect_app(text(body, "id")),
            "/api/fallback-order" => {
                let order = router::parse_fallback_order(order(body).as_deref());
                self.change_config(false, |cfg| {
                    cfg.fallback_order = order.clone();
                    Ok(())
                })?;
                Ok(json!({ "ok": true, "fallbackOrder": order }))
            }
            "/api/notice/dismiss" => {
                let _ = fs::remove_file(self.data_dir.join("upgrade-notice.json"));
                self.lock().upgrade_notice = None;
                Ok(json!({ "ok": true }))
            }
            "/api/dashboard/open" => self.open_dashboard(),

            "/api/context/refresh" => {
                let (_, project) = self.open_project()?;
                let project_context = self.scan_context(&project);
                let latest_checkpoint = self.hub.latest_checkpoint(&project).map_err(internal)?;
                Ok(json!({ "ok": true, "projectContext": project_context, "latestCheckpoint": latest_checkpoint }))
            }
            "/api/handoff/switch" => self.hand_off(body),
            "/api/chats" => self.chats(body),
            "/api/courier" => self.set_courier(body),
            "/api/hub/brief" => {
                let (_, project) = self.open_project()?;
                let field = |key: &str| body.get(key).and_then(Value::as_str);
                let brief = self
                    .hub
                    .set_brief(&project, field("title"), field("goal"), field("rules"), text(body, "updatedBy"))
                    .map_err(internal)?;
                Ok(json!({ "ok": true, "brief": brief }))
            }
            "/api/hub/task" => {
                let (_, project_dir) = self.open_project()?;
                let own = |key: &str| text(body, key).to_string();
                let task = self
                    .hub
                    .create_task(CreateTaskInput {
                        title: own("title"),
                        from_ai: own("fromAi"),
                        to_ai: own("toAi"),
                        summary_done: own("summaryDone"),
                        files_changed: list(body, "filesChanged")?.unwrap_or_default(),
                        next_steps: own("nextSteps"),
                        open_questions: own("openQuestions"),
                        priority: own("priority"),
                        project_dir,
                    })
                    .map_err(internal)?;
                Ok(json!({ "ok": true, "task": task }))
            }
            "/api/hub/task/close" => self.close_task(body),
            "/api/notifications" => self.set_notifications(body),
            "/api/language" => self.set_language(body),
            "/api/notify/ack" => {
                // Only the legacy empty request may omit the event ID.
                let ack_id = match body.get("eventId") {
                    None if body.as_object().is_some_and(|o| o.is_empty()) => None,
                    value => Some(value.and_then(Value::as_u64).filter(|id| *id > 0)
                        .ok_or_else(|| (400, "Expected a positive integer eventId".to_string()))?),
                };
                let mut st = self.lock();
                let cleared = match (ack_id, &st.pending_open_task) {
                    (Some(id), Some(pending)) => pending.event_id == id,
                    (None, _) => st.pending_open_task.is_some(),
                    (Some(_), None) => false,
                };
                if cleared {
                    st.pending_open_task = None;
                }
                Ok(json!({ "ok": true, "cleared": cleared }))
            }
            "/api/hub/note" => {
                let (_, project) = self.open_project()?;
                let note = self
                    .hub
                    .save_note(&project, text(body, "key"), text(body, "content"), text(body, "author"))
                    .map_err(internal)?;
                Ok(json!({ "ok": true, "note": note }))
            }
            "/api/hub/assign" => self.assign_records(body),
            "/api/hub/restore" => {
                self.hub.restore_last_good().map_err(internal)?;
                self.log("Đã khôi phục lịch sử từ bản tốt gần nhất (hub.json.bak).");
                Ok(json!({ "ok": true }))
            }
            "/api/data/clear" => self.clear_data(body),

            "/api/channels/refresh" => {
                let channels = self.scan_channels();
                Ok(json!({ "ok": true, "channels": channels }))
            }
            "/api/pipeline/start" => {
                let (cfg, project_dir) = self.shown_project(body)?;
                let request: StartPipelineRequest = serde_json::from_value(body.clone())
                    .map_err(|e| (400, format!("Dữ liệu pipeline không hợp lệ: {}", e)))?;
                let request = StartPipelineRequest {
                    project_dir,
                    language: cfg.language.clone(),
                    ..request
                };
                let pipeline = self.pipeline.start(request, &cfg.allowed_roots(), &cfg.denied_paths)?;
                Ok(json!({ "ok": true, "pipeline": pipeline }))
            }
            "/api/pipeline/stop" => Ok(json!({ "ok": true, "pipeline": self.pipeline.stop() })),
            "/api/pipeline/clear" => Ok(json!({ "ok": true, "pipeline": self.pipeline.clear()? })),

            "/api/pick-folder" => {
                let en = self.current_language() == "en";
                let title = match (text(body, "purpose"), en) {
                    ("extra", true) => "Select extra folder to grant AI access",
                    ("extra", false) => "Chọn thư mục cấp thêm quyền cho AI",
                    ("denied", true) => "Select folder to block",
                    ("denied", false) => "Chọn thư mục cần chặn",
                    (_, true) => "Select project folder for AI Handoff MCP",
                    (_, false) => "Chọn thư mục dự án cho AI Handoff MCP",
                };
                let (reply_tx, answer) = mpsc::channel();
                (self.notify)(AppEvent::PickFolder { title, reply_tx });
                let picked = answer.recv().ok().flatten().map(|p| p.to_string_lossy().to_string());
                Ok(json!({ "cancelled": picked.is_none(), "path": picked }))
            }
            "/api/pick-images" => {
                let cfg = self.config()?;
                let en = cfg.language == "en";
                let (title, filter_name) = if en {
                    ("Select images to attach", "Images")
                } else {
                    ("Chọn hình ảnh đính kèm", "Hình ảnh")
                };
                let (reply_tx, answer) = mpsc::channel();
                (self.notify)(AppEvent::PickImages {
                    title,
                    filter_name,
                    start_dir: valid_active_project(&cfg),
                    reply_tx,
                });
                let paths = answer.recv().unwrap_or_default();
                Ok(json!({ "images": self.check_images(paths.iter().map(|p| p.to_string_lossy().to_string()))? }))
            }
            "/api/images/paste" => self.save_pasted_image(body),
            "/api/images/check" => {
                Ok(json!({ "images": self.check_images(list(body, "paths")?.unwrap_or_default().into_iter())? }))
            }

            "/api/autostart" => {
                self.needs_desktop()?;
                let enabled = flag(body, "enabled").unwrap_or(false);
                autostart::set_autostart(&self.exe_path(), enabled).map_err(internal)?;
                Ok(json!({ "ok": true, "autostartEnabled": self.autostart_state().0 }))
            }
            "/api/shortcut" => {
                self.needs_desktop()?;
                let path = self.create_desktop_shortcut().map_err(internal)?;
                Ok(json!({ "ok": true, "path": path }))
            }
            "/api/quit" => {
                let me = Arc::clone(self);
                thread::spawn(move || {
                    // Let this answer reach the window first.
                    thread::sleep(Duration::from_millis(120));
                    (me.notify)(AppEvent::Quit);
                });
                Ok(json!({ "ok": true }))
            }
            _ => Err((404, "Not found".to_string())),
        }
    }

    fn needs_desktop(&self) -> Result<(), ApiError> {
        if self.headless {
            return Err((409, "Chức năng này không dùng được khi app chạy với --headless.".to_string()));
        }
        Ok(())
    }

    /// Open a project. The running server follows by itself: it re-reads .env before every call.
    fn select_project(self: &Arc<Self>, raw_path: &str) -> ApiResult {
        let raw_path = strip_quotes(raw_path);
        if raw_path.is_empty() {
            return Err((400, "Vui lòng chọn đường dẫn thư mục dự án.".to_string()));
        }
        let target = Path::new(&raw_path);
        if !target.is_dir() {
            return Err((400, "Thư mục dự án không tồn tại hoặc không hợp lệ.".to_string()));
        }
        let project = canonical_clean_dir(target);
        let mut dropped = Vec::new();
        self.change_config(false, |cfg| {
            if access::blocked_by(&raw_path, &cfg.denied_paths).is_some() {
                return Err((
                    403,
                    "Không thể chọn thư mục nhạy cảm nằm trong danh sách bảo mật (MCP_DENY_PATHS).".to_string(),
                ));
            }
            dropped = cfg.open_project(&project);
            Ok(())
        })?;

        let project_context = self.scan_context(&project);
        // The folder is selected now. Whether MCP is ready is a separate question with its own answer.
        let server_error = self.start_server().err().map(|(_, message)| localize(&self.current_language(), &message));
        let running = self.running();
        Ok(json!({
            "ok": true,
            "activeProject": project,
            "projectContext": project_context,
            "removedExtraRoots": dropped,
            "serverReady": running.server,
            "serverError": server_error,
            "running": running,
        }))
    }

    /// Change any of the settings in the request; the others keep their value.
    fn save_config(self: &Arc<Self>, body: &Value) -> ApiResult {
        let port = whole_number(body, "port", 1, 65535, "Cổng (port) phải là số nguyên từ 1 đến 65535.")?;
        let timeout = whole_number(body, "commandTimeout", 1000, 86_400_000, "commandTimeout phải >= 1000 ms.")?;
        let max_output = whole_number(body, "maxOutput", 1024, 1 << 30, "maxOutput phải >= 1024 bytes.")?;
        let extra_roots = list(body, "extraRoots")?;
        let denied_paths = list(body, "deniedPaths")?;
        let requested_lang = parse_language(body)?;
        let env_file = self.env_file.to_string_lossy().to_string();

        // Single switches are easy to flip back; the whole form keeps a copy of the old file.
        let req_notifications = flag(body, "notificationsEnabled");
        let backup_path = self.change_config_then(
            port.is_some(),
            |cfg| {
                if let Some(paths) = denied_paths {
                    cfg.denied_paths = unique_paths([vec![env_file], paths].concat());
                }
                if let Some(dirs) = extra_roots {
                    cfg.extra_roots = checked_extra_roots(dirs, &cfg.extra_roots, cfg.active_project.as_deref())?;
                }
                for dir in cfg.allowed_roots() {
                    if access::blocked_by(&dir, &cfg.denied_paths).is_some() {
                        return Err((400, format!("Thư mục {} vừa được cấp quyền vừa bị chặn. Hãy bỏ một trong hai.", dir)));
                    }
                }
                cfg.port = port.map_or(cfg.port, |n| n as u16);
                cfg.command_timeout = timeout.unwrap_or(cfg.command_timeout);
                cfg.max_output = max_output.unwrap_or(cfg.max_output);
                cfg.shell_enabled = flag(body, "shellEnabled").unwrap_or(cfg.shell_enabled);
                cfg.audit_detail = flag(body, "auditDetail").unwrap_or(cfg.audit_detail);
                cfg.autostart_server = flag(body, "autostartServer").unwrap_or(cfg.autostart_server);
                if let Some(enabled) = req_notifications {
                    cfg.notifications_enabled = enabled;
                }
                if let Some(ref lang) = requested_lang {
                    cfg.language = lang.clone();
                }
                if let Some(order) = order(body) {
                    cfg.fallback_order = router::parse_fallback_order(Some(&order));
                }
                Ok(())
            },
            |cfg| {
                if req_notifications.is_some() {
                    self.notify_watcher.set_enabled(cfg.notifications_enabled);
                }
                if let Some(ref lang) = requested_lang {
                    self.notify_watcher.set_language(lang);
                    (self.notify)(AppEvent::LanguageChanged(lang.clone()));
                }
            },
        )?;

        let restarted = flag(body, "restart").unwrap_or(false) && self.is_server_active();
        if restarted {
            self.stop_server();
            self.start_server()?;
        }
        let cfg = self.config()?;
        let restart_needed = self.running().port.is_some_and(|port| port != cfg.port);
        Ok(json!({
            "ok": true,
            "config": cfg.to_public(),
            "backupPath": backup_path,
            "restarted": restarted,
            "restartNeeded": restart_needed,
        }))
    }

    fn regenerate_key(self: &Arc<Self>) -> ApiResult {
        let key = generate_key();
        self.change_config(true, |cfg| {
            cfg.api_key = key.clone();
            Ok(())
        })?;
        // The new key applies at once; restarting also ends dashboard sessions opened with the old one.
        let restarted = self.is_server_active();
        if restarted {
            self.stop_server();
            self.start_server()?;
        }
        Ok(json!({ "ok": true, "apiKey": key, "restarted": restarted }))
    }

    /// What an AI app needs to reach this app's server.
    fn mcp_server(&self) -> Result<connect::Server, ApiError> {
        let cfg = self.config()?;
        Ok(connect::Server {
            url: format!("http://127.0.0.1:{}/mcp", cfg.port),
            key: cfg.api_key,
            script: self.server_file.to_string_lossy().to_string(),
            env_file: self.env_file.to_string_lossy().to_string(),
        })
    }

    fn connections(&self) -> ApiResult {
        let connections = connect::connections(&Folders::of_user(), &self.mcp_server()?);
        Ok(json!({ "connections": connections, "courier": self.courier().state() }))
    }

    /// Add this app's server to the settings of one AI app.
    fn connect_app(&self, id: &str) -> ApiResult {
        if id == "claude" && !self.headless && connect::claude_desktop_is_running() {
            return Err((409, "Claude Desktop đang chạy và có thể ghi đè cấu hình. Hãy thoát hẳn nó, kể cả ở khay hệ thống, rồi bấm lại.".to_string()));
        }
        let written = connect::connect(id, &Folders::of_user(), &self.mcp_server()?).map_err(|reason| (409, reason))?;
        for (i, file) in written.files.iter().enumerate() {
            let backup = written.backups.get(i).map(|b| format!(" Bản cũ: {}", b)).unwrap_or_default();
            self.log(&format!("Đã kết nối {} trong {}.{}", written.name, file, backup));
        }
        Ok(json!({ "ok": true, "written": written, "connections": self.connections()?["connections"] }))
    }

    /// Open the dashboard in the browser, signed in with a one-time ticket instead of the key.
    fn open_dashboard(&self) -> ApiResult {
        let Some(port) = self.running().port else {
            return Err((409, "Hãy bật Local MCP trước khi mở Dashboard.".to_string()));
        };
        let failed = |detail: String| internal(format!("Không mở được Dashboard: {}", detail));
        let answer = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(5))
            .build()
            .post(&format!("http://127.0.0.1:{}/api/dashboard/ticket", port))
            .set("Authorization", &format!("Bearer {}", self.config()?.api_key))
            .call()
            .map_err(|e| failed(e.to_string()))?
            .into_string()
            .map_err(|e| failed(e.to_string()))?;
        let answer: Value = serde_json::from_str(&answer).map_err(|e| failed(e.to_string()))?;
        let ticket = answer["ticket"].as_str().ok_or_else(|| failed("server không trả về vé đăng nhập".to_string()))?;
        let url = format!("http://127.0.0.1:{}/dashboard#ticket={}", port, ticket);
        (self.notify)(AppEvent::OpenUrl(url.clone()));
        Ok(json!({ "ok": true, "url": url }))
    }

    /// Materialize one image on Send. The caller cannot choose a filename or destination.
    fn save_pasted_image(&self, body: &Value) -> ApiResult {
        if text(body, "projectDir").is_empty() {
            return Err((400, "Missing projectDir".into()));
        }
        // Fail fast on project mismatch (409) before allocating/decoding up to 10 MB of base64.
        self.shown_project(body)?;
        let bytes = STANDARD.decode(text(body, "data")).map_err(|_| (400, "Invalid base64".to_string()))?;
        if bytes.len() as u64 > access::MAX_IMAGE_BYTES {
            return Err((413, "Image exceeds 10 MB".into()));
        }
        let ext = access::image_extension(&bytes).ok_or_else(|| (415, "Unsupported image".to_string()))?;
        let _gate = self.env_gate.lock().unwrap_or_else(|e| e.into_inner());
        let (cfg, project) = self.shown_project(body)?;
        let root = Path::new(&project);
        let dir = root.join(access::PASTED_IMAGE_DIR);
        let blocked = || (403, "Cannot use .ai-handoff-images in this project".to_string());
        let io_error = |e: std::io::Error| internal(e.to_string());
        let allowed = |p: &Path| access::blocked_by(&p.to_string_lossy(), &cfg.denied_paths).is_none();
        if !allowed(&dir) || !same_project(&canonical_clean_dir(root), &project) {
            return Err(blocked());
        }
        let created = match fs::create_dir(&dir) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(e) => return Err(io_error(e)),
        };
        // Refuse symlinks and junctions, even to other folders granted to the AI.
        let resolved = fs::canonicalize(&dir).map_err(io_error)?;
        if !same_project(&resolved.to_string_lossy(), &dir.to_string_lossy()) || !allowed(&dir) {
            if created {
                let _ = fs::remove_dir(&dir);
            }
            return Err(blocked());
        }
        let ignore = dir.join(".gitignore");
        let name = format!("paste-{}.{}", &generate_key()[..16], ext);
        let path = dir.join(&name);
        let tmp = dir.join(format!("{}.{}.tmp", name, std::process::id()));
        if !allowed(&ignore) || !allowed(&path) || !allowed(&tmp) {
            if created {
                let _ = fs::remove_dir(&dir);
            }
            return Err(blocked());
        }
        // Don't modify any existing ignore rules. Fail closed if the folder is not ours.
        if created {
            if let Err(e) = fs::File::create_new(&ignore).and_then(|mut f| f.write_all(b"*\n")) {
                let _ = fs::remove_dir(&dir);
                return Err(io_error(e));
            }
        } else {
            let meta = fs::symlink_metadata(&ignore).map_err(|_| blocked())?;
            if !meta.is_file() || meta.len() != 2 || fs::read(&ignore).map_err(io_error)? != b"*\n" {
                return Err(blocked());
            }
        }
        let written = fs::File::create_new(&tmp)
            .and_then(|mut file| {
                file.write_all(&bytes)?;
                file.sync_all()
            })
            .and_then(|()| crate::storage::retry_transient(|| fs::rename(&tmp, &path)));
        if let Err(e) = written {
            let _ = fs::remove_file(&tmp);
            return Err(io_error(e));
        }
        Ok(json!({ "path": path }))
    }

    /// Which picked images the AI will not be able to open. Access is never widened for them.
    pub(super) fn check_images(&self, paths: impl Iterator<Item = String>) -> Result<Vec<Value>, ApiError> {
        let cfg = self.config()?;
        let roots = cfg.allowed_roots();
        Ok(paths
            .map(|path| {
                json!({
                    "problem": access::image_problem_for_lang(&path, &roots, &cfg.denied_paths, &cfg.language),
                    "path": path
                })
            })
            .collect())
    }

    fn notify_open(&self, body: &Value) -> ApiResult {
        let task_id = parse_task_id(body, "taskId")?;
        let project_dir = text(body, "projectDir").to_string();
        let mut st = self.lock();
        st.next_notify_event_id += 1;
        let event_id = st.next_notify_event_id;
        st.pending_open_task = Some(PendingOpenTask { event_id, id: task_id, project_dir });
        drop(st);
        (self.notify)(AppEvent::FocusWindow);
        Ok(json!({ "ok": true, "eventId": event_id }))
    }

    fn set_notifications(&self, body: &Value) -> ApiResult {
        let Some(enabled) = flag(body, "enabled") else {
            return Err((400, "Thiếu trường enabled (true/false).".to_string()));
        };
        self.change_config_then(
            false,
            |cfg| {
                cfg.notifications_enabled = enabled;
                Ok(())
            },
            |cfg| {
                self.notify_watcher.set_enabled(cfg.notifications_enabled);
            },
        )?;
        Ok(json!({ "ok": true, "notificationsEnabled": enabled }))
    }

    fn set_language(&self, body: &Value) -> ApiResult {
        let Some(lang) = parse_language(body)? else {
            return Err((400, "Field \"language\" must be \"vi\" or \"en\".".to_string()));
        };
        self.change_config_then(
            false,
            |cfg| {
                cfg.language = lang.clone();
                Ok(())
            },
            |cfg| {
                self.notify_watcher.set_language(&cfg.language);
                (self.notify)(AppEvent::LanguageChanged(cfg.language.clone()));
            },
        )?;
        Ok(json!({ "ok": true, "language": lang }))
    }

    fn close_task(&self, body: &Value) -> ApiResult {
        let id = parse_task_id(body, "id")?;
        let (_, project) = self.open_project()?;
        let shown = text(body, "projectDir");
        if shown.is_empty() {
            return Err((400, "Thiếu trường projectDir.".to_string()));
        }
        if !same_project(shown, &project) {
            return Err((
                409,
                format!(
                    "Dự án đang mở đã đổi sang {}, nên app chưa đóng task. Hãy xem lại rồi thử lần nữa.",
                    folder_name(&project)
                ),
            ));
        }

        // Verify the task exists and belongs to the open project before touching anything.
        let target = self
            .hub
            .all_tasks()
            .map_err(internal)?
            .into_iter()
            .find(|t| t.id == id)
            .ok_or_else(|| (404, format!("Không tìm thấy task #{}.", id)))?;
        if !same_project(&target.project_dir, &project) {
            return Err((
                409,
                format!("Task #{} không thuộc dự án đang mở.", id),
            ));
        }

        // If a CLI run is actively executing this task, require explicit stopCli confirmation.
        let pl = self.pipeline.snapshot().pipeline;
        let cli_running_for_task = pl.status == "running"
            && (pl.steps.iter().any(|s| s.task_id == Some(id) && s.status == "running")
                || (target.status == "in_progress"
                    && target.run_id.is_some()
                    && target.run_id == pl.run_id));
        if cli_running_for_task {
            if flag(body, "stopCli") != Some(true) {
                return Err((
                    409,
                    format!(
                        "Task #{} đang chạy CLI. Xác nhận dừng luôn CLI để đóng task.",
                        id
                    ),
                ));
            }
            self.pipeline.stop_and_wait(Duration::from_secs(5));
        }

        let reason = text(body, "reason");
        let reason = if reason.is_empty() {
            "Người dùng đã đóng task."
        } else {
            reason
        };
        let task = self
            .hub
            .end_task(id, "user", Ending::Cancelled, reason)
            .map_err(|err| {
                if err.starts_with("Không tìm thấy task #") {
                    (404, err)
                } else {
                    internal(err)
                }
            })?;
        // Only suppress after the task actually ended as cancelled (never if close failed or it raced to done).
        if task.status == "cancelled" {
            self.notify_watcher.mark_suppressed(id);
        }
        Ok(json!({ "ok": true, "task": task, "stoppedCli": cli_running_for_task }))
    }

    /// The open project, for something that the user confirmed in the window. The window may have asked while
    /// another project was open (`projectDir`), and then it must not happen to this one.
    pub(super) fn shown_project(&self, body: &Value) -> Result<(EnvConfig, String), ApiError> {
        let (cfg, project) = self.open_project()?;
        let shown = text(body, "projectDir");
        if shown.is_empty() || same_project(shown, &project) {
            return Ok((cfg, project));
        }
        Err((409, format!("Dự án đang mở đã đổi sang {}, nên app chưa làm gì. Hãy xem lại rồi thử lần nữa.", folder_name(&project))))
    }

    fn assign_records(&self, body: &Value) -> ApiResult {
        let records: Vec<(String, String)> = body
            .get("records")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|r| (text(r, "kind").to_string(), r.get("id").and_then(Value::as_str).unwrap_or("").to_string()))
            .collect();
        if records.is_empty() {
            return Err((400, "Hãy chọn ít nhất một bản ghi.".to_string()));
        }
        let project = match flag(body, "shared") {
            Some(true) => None,
            _ => Some(self.shown_project(body)?.1),
        };
        let assigned = self.hub.assign(&records, project.as_deref()).map_err(internal)?;
        Ok(json!({ "ok": true, "assigned": assigned }))
    }

    fn clear_data(&self, body: &Value) -> ApiResult {
        let project = match text(body, "scope") {
            "project" => Some(self.shown_project(body)?.1),
            "" | "all" => None,
            other => return Err((400, format!("scope không hợp lệ: {}", other))),
        };
        // Clearing while a CLI runs would leave its task without a place to report to.
        self.pipeline.clear()?;
        match project {
            Some(project) => self.hub.clear_project(&project).map_err(internal)?,
            None => {
                self.hub.clear_all().map_err(internal)?;
                self.lock().server_logs.lines.clear();
            }
        }
        self.emit_state_changed();
        Ok(json!({ "ok": true }))
    }
}

/// Folders granted on top of the project: they must exist, and must not repeat the project itself.
fn parse_task_id(body: &Value, key: &str) -> Result<u64, ApiError> {
    let parsed = body.get(key).and_then(|v| {
        v.as_u64()
            .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
    });
    match parsed {
        Some(id) if id >= 1 => Ok(id),
        _ => Err((400, format!("{} phải là số nguyên dương.", key))),
    }
}

fn checked_extra_roots(dirs: Vec<String>, current: &[String], project: Option<&str>) -> Result<Vec<String>, ApiError> {
    let mut checked = Vec::new();
    for dir in unique_paths(dirs) {
        if current.contains(&dir) {
            checked.push(dir);
        } else if Path::new(&dir).is_dir() {
            checked.push(canonical_clean_dir(Path::new(&dir)));
        } else {
            return Err((400, format!("Thư mục cấp thêm không tồn tại: {}", dir)));
        }
    }
    checked.retain(|dir| !project.is_some_and(|p| is_same_or_inside(dir, p)));
    Ok(unique_paths(checked))
}

fn parse_language(body: &Value) -> Result<Option<String>, ApiError> {
    let Some(raw) = body.get("language") else {
        return Ok(None);
    };
    match raw.as_str().map(|s| s.trim().to_ascii_lowercase()) {
        Some(s) if s == "vi" || s == "en" => Ok(Some(s)),
        _ => Err((400, "Field \"language\" must be \"vi\" or \"en\".".to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::testing::TempDir;

    #[test]
    fn inject_token_inserts_before_head_close() {
        let html = "<html><head><title>Test</title></head><body></body></html>";
        let out = inject_token_into_html(html, "abc_123");
        assert!(out.contains("window.__APP_TOKEN__ = \"abc_123\";"));
        assert!(out.find("window.__APP_TOKEN__").unwrap() < out.find("</head>").unwrap());
    }

    #[test]
    fn only_loopback_host_names_are_served() {
        for ok in ["127.0.0.1:5000", "localhost:5000", "127.0.0.1", "localhost"] {
            assert!(is_loopback_host(Some(ok)), "{}", ok);
        }
        for bad in ["evil.example:5000", "127.0.0.1.evil.example", "localhost.evil.example:80", "", "[::1]:5000"] {
            assert!(!is_loopback_host(Some(bad)), "{}", bad);
        }
        assert!(!is_loopback_host(None));
    }

    #[test]
    fn numbers_outside_the_range_are_refused() {
        let port = |body: Value| whole_number(&body, "port", 1, 65535, "bad");
        assert_eq!(port(json!({})), Ok(None));
        assert_eq!(port(json!({ "port": 8123 })), Ok(Some(8123)));
        assert_eq!(port(json!({ "port": " 9000 " })), Ok(Some(9000)));
        for bad in [json!(0), json!(70000), json!("x"), json!(null), json!(-1)] {
            assert!(port(json!({ "port": bad })).is_err());
        }
    }

    #[test]
    fn extra_folders_must_exist_and_lie_outside_the_project() {
        let dir = TempDir::new("extra_roots");
        let path = |name: &str| canonical_clean_dir(&dir.join(name));
        for name in ["project/src", "libs"] {
            fs::create_dir_all(dir.join(name)).unwrap();
        }
        let project = path("project");
        let picked = vec![path("libs"), path("libs"), path("project"), path("project/src")];
        assert_eq!(checked_extra_roots(picked, &[], Some(&project)).unwrap(), vec![path("libs")]);
        assert!(checked_extra_roots(vec![path("gone")], &[], Some(&project)).is_err());
        // A folder granted earlier may be on a drive that is not connected right now.
        assert_eq!(checked_extra_roots(vec![path("gone")], &[path("gone")], None).unwrap(), vec![path("gone")]);
    }

    #[test]
    fn parse_language_rejects_invalid_and_allows_missing() {
        assert_eq!(parse_language(&json!({})), Ok(None));
        assert_eq!(parse_language(&json!({ "language": "en" })), Ok(Some("en".to_string())));
        assert_eq!(parse_language(&json!({ "language": " VI " })), Ok(Some("vi".to_string())));
        for bad in [json!("fr"), json!(""), json!("   "), json!(123), json!(null), json!(true)] {
            assert_eq!(parse_language(&json!({ "language": bad })).unwrap_err().0, 400, "{bad}");
        }
    }

    #[test]
    fn parse_task_id_accepts_positive_integers_only() {
        assert_eq!(parse_task_id(&json!({ "id": 12 }), "id"), Ok(12));
        assert_eq!(parse_task_id(&json!({ "taskId": " 7 " }), "taskId"), Ok(7));
        for bad in [json!({}), json!({ "id": 0 }), json!({ "id": -1 }), json!({ "id": "abc" }), json!({ "id": 1.5 })] {
            assert!(parse_task_id(&bad, "id").is_err(), "{}", bad);
        }
    }
}
