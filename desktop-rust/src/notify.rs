//! Background watcher that notifies the user when a task finishes (`done`) or fails (`failed`).
//!
//! On Windows, sends native WinRT `ToastNotification`s directly from Rust via the `windows` crate
//! (zero PowerShell `Register-ObjectEvent` issues, works in Windows Action Center after banner
//! auto-hides, uses the app's own `AppUserModelID`, and logs every error).
//!
//! When `AI_HANDOFF_TEST_NOTIFY_LOG` is set to a non-empty path, events are appended as JSONL
//! instead of displaying a real Windows toast.

use crate::hub::{HubStore, Task};
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime};

const POLL_INTERVAL: Duration = Duration::from_secs(2);
const POLL_SLICE: Duration = Duration::from_millis(100);
const BODY_MAX_CHARS: usize = 140;
const TEST_NOTIFY_ENV: &str = "AI_HANDOFF_TEST_NOTIFY_LOG";

#[cfg(windows)]
pub const APP_USER_MODEL_ID: &str = "Duc1011.AIHandoffMCP";
#[cfg(windows)]
const MAX_ACTIVE_TOASTS: usize = 20;

pub type ActivateCallback = Arc<dyn Fn(u64, String) + Send + Sync + 'static>;
pub type ErrorCallback = Arc<dyn Fn(String) + Send + Sync + 'static>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotifyEvent {
    pub task_id: u64,
    pub status: String,
    pub project_dir: String,
    pub title: String,
    pub body: String,
}

struct WatcherInner {
    notified_ids: HashSet<u64>,
    seen_terminal_initialized: bool,
    last_mtime: Option<SystemTime>,
    last_len: Option<u64>,
    enabled: bool,
    language: String,
}

#[derive(Clone)]
pub struct TaskNotifyWatcher {
    inner: Arc<Mutex<WatcherInner>>,
    stop_flag: Arc<AtomicBool>,
    headless: bool,
    #[cfg(windows)]
    toast_keepalive: Arc<Mutex<VecDeque<ActiveToast>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeliveryTarget {
    TestLog,
    SkippedHeadless,
    WindowsToast,
}

fn delivery_target(headless: bool, has_test_log: bool) -> DeliveryTarget {
    if has_test_log {
        DeliveryTarget::TestLog
    } else if headless {
        DeliveryTarget::SkippedHeadless
    } else {
        DeliveryTarget::WindowsToast
    }
}

#[cfg(windows)]
struct ActiveToast {
    toast: windows::UI::Notifications::ToastNotification,
    token: windows::Foundation::EventRegistrationToken,
}

// ToastNotification is an agile WinRT object (`IAgileObject`); keeping it alive lets the
// `Activated` handler fire even after the banner moves into Windows Action Center.
#[cfg(windows)]
unsafe impl Send for ActiveToast {}

#[cfg(windows)]
impl Drop for ActiveToast {
    fn drop(&mut self) {
        let _ = self.toast.RemoveActivated(self.token);
    }
}

impl TaskNotifyWatcher {
    pub fn new(enabled: bool, headless: bool) -> Self {
        Self {
            inner: Arc::new(Mutex::new(WatcherInner {
                notified_ids: HashSet::new(),
                seen_terminal_initialized: false,
                last_mtime: None,
                last_len: None,
                enabled,
                language: "vi".to_string(),
            })),
            stop_flag: Arc::new(AtomicBool::new(false)),
            headless,
            #[cfg(windows)]
            toast_keepalive: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_ACTIVE_TOASTS))),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WatcherInner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Seed all currently terminal tasks (`done`, `failed`, `cancelled`) so existing/old tasks
    /// never fire notifications on startup or upgrade.
    pub fn seed_from_hub(&self, hub: &HubStore) {
        let meta_sig = file_signature(hub.hub_json_path());
        let tasks = hub.all_tasks().ok();
        let mut inner = self.lock();
        if let Some(tasks) = tasks {
            for task in tasks {
                if is_terminal_status(&task.status) {
                    inner.notified_ids.insert(task.id);
                }
            }
            inner.last_mtime = meta_sig.0;
            inner.last_len = meta_sig.1;
            inner.seen_terminal_initialized = true;
        }
    }

    /// Mark a task ID as suppressed (e.g. after it has been closed by the user) so it will never notify.
    pub fn mark_suppressed(&self, task_id: u64) {
        self.lock().notified_ids.insert(task_id);
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.lock().enabled = enabled;
    }

    pub fn set_language(&self, lang: &str) {
        self.lock().language = crate::env_config::normalize_language(Some(lang));
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn language(&self) -> String {
        self.lock().language.clone()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn is_enabled(&self) -> bool {
        self.lock().enabled
    }

    pub fn stop(&self) {
        self.stop_flag.store(true, Ordering::Release);
    }

    /// Poll `hub_json_path` once. Skips file reads when `(mtime, len)` is unchanged. Emits each
    /// `done`/`failed` task at most once; `cancelled` tasks and tasks finishing while muted are
    /// silently recorded so re-enabling never floods old tasks.
    pub fn check_hub_file(
        &self,
        hub_json_path: &Path,
        hub: &HubStore,
        on_activate: &ActivateCallback,
        on_error: &ErrorCallback,
    ) -> Vec<NotifyEvent> {
        self.check_hub_file_with(hub_json_path, hub, |event| {
            self.deliver_event(event, on_activate, on_error);
        })
    }

    fn deliver_event(
        &self,
        event: &NotifyEvent,
        on_activate: &ActivateCallback,
        on_error: &ErrorCallback,
    ) -> DeliveryTarget {
        let test_log_path = std::env::var_os(TEST_NOTIFY_ENV).filter(|p| !p.is_empty());
        let target = delivery_target(self.headless, test_log_path.is_some());
        match target {
            DeliveryTarget::TestLog => {
                if let Some(log_path) = test_log_path {
                    if let Err(err) = append_test_notify_log(Path::new(&log_path), event) {
                        on_error(format!("Không ghi được notify test log: {}", err));
                    }
                }
            }
            DeliveryTarget::SkippedHeadless => {}
            DeliveryTarget::WindowsToast => {
                if let Err(err) = self.show_windows_toast(event, Arc::clone(on_activate)) {
                    let msg = format!("Không hiện được thông báo Windows cho task #{}: {}", event.task_id, err);
                    eprintln!("AI Handoff MCP: {}", msg);
                    on_error(msg);
                }
            }
        }
        target
    }

    #[cfg(windows)]
    fn show_windows_toast(
        &self,
        event: &NotifyEvent,
        on_activate: ActivateCallback,
    ) -> Result<(), String> {
        let active = show_winrt_toast(event, on_activate)?;
        let mut keep = self
            .toast_keepalive
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        keep.push_back(active);
        while keep.len() > MAX_ACTIVE_TOASTS {
            keep.pop_front();
        }
        Ok(())
    }

    #[cfg(not(windows))]
    fn show_windows_toast(
        &self,
        _event: &NotifyEvent,
        _on_activate: ActivateCallback,
    ) -> Result<(), String> {
        Ok(())
    }

    fn check_hub_file_with(
        &self,
        hub_json_path: &Path,
        hub: &HubStore,
        mut deliver: impl FnMut(&NotifyEvent),
    ) -> Vec<NotifyEvent> {
        let Ok(meta) = fs::metadata(hub_json_path) else {
            return Vec::new();
        };
        let mtime = meta.modified().ok();
        let len = Some(meta.len());

        {
            let inner = self.lock();
            if inner.last_mtime == mtime && inner.last_len == len {
                return Vec::new();
            }
        }

        let tasks = match hub.all_tasks() {
            Ok(tasks) => tasks,
            Err(_) => {
                // Record signature so a damaged hub.json does not cause repeated disk reads until modified.
                let mut inner = self.lock();
                inner.last_mtime = mtime;
                inner.last_len = len;
                return Vec::new();
            }
        };

        let events = {
            let mut inner = self.lock();
            inner.last_mtime = mtime;
            inner.last_len = len;

            if !inner.seen_terminal_initialized {
                for task in tasks {
                    if is_terminal_status(&task.status) {
                        inner.notified_ids.insert(task.id);
                    }
                }
                inner.seen_terminal_initialized = true;
                return Vec::new();
            }

            let mut out = Vec::new();
            for task in &tasks {
                if !is_terminal_status(&task.status) {
                    continue;
                }
                if !inner.notified_ids.insert(task.id) {
                    continue;
                }
                // User-closed tasks never notify; tasks ending while muted are marked seen without flooding later.
                if task.status == "cancelled" || !inner.enabled {
                    continue;
                }
                if let Some(event) = build_notify_event(task, &inner.language) {
                    out.push(event);
                }
            }
            out
        };

        for event in &events {
            deliver(event);
        }
        events
    }

    pub fn start_watcher_thread(
        &self,
        hub_json_path: PathBuf,
        hub: Arc<HubStore>,
        on_activate: ActivateCallback,
        on_error: ErrorCallback,
    ) -> thread::JoinHandle<()> {
        let watcher = self.clone();
        watcher.stop_flag.store(false, Ordering::Release);
        thread::spawn(move || {
            let slices = (POLL_INTERVAL.as_millis() / POLL_SLICE.as_millis()).max(1);
            while !watcher.stop_flag.load(Ordering::Acquire) {
                watcher.check_hub_file(&hub_json_path, &hub, &on_activate, &on_error);
                for _ in 0..slices {
                    if watcher.stop_flag.load(Ordering::Acquire) {
                        return;
                    }
                    thread::sleep(POLL_SLICE);
                }
            }
        })
    }
}

fn file_signature(path: &Path) -> (Option<SystemTime>, Option<u64>) {
    match fs::metadata(path) {
        Ok(meta) => (meta.modified().ok(), Some(meta.len())),
        Err(_) => (None, None),
    }
}

fn is_terminal_status(status: &str) -> bool {
    matches!(status, "done" | "failed" | "cancelled")
}

fn ai_display_name(completed_by: &str, to_ai: &str) -> String {
    let raw = if !completed_by.trim().is_empty() {
        completed_by.trim()
    } else if !to_ai.trim().is_empty() {
        to_ai.trim()
    } else {
        return "AI".to_string();
    };
    match raw.to_ascii_lowercase().as_str() {
        "chatgpt" | "codex" => "Codex".to_string(),
        "claude" => "Claude".to_string(),
        "gemini" => "Gemini".to_string(),
        _ => {
            let mut chars = raw.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "AI".to_string(),
            }
        }
    }
}

fn summarize_body(task: &Task) -> String {
    let source = if !task.result_summary.trim().is_empty() {
        task.result_summary.trim()
    } else {
        task.title.trim()
    };
    let single_line = source.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = single_line.chars();
    let head: String = chars.by_ref().take(BODY_MAX_CHARS).collect();
    if chars.next().is_some() {
        let truncated: String = head.chars().take(BODY_MAX_CHARS - 1).collect();
        format!("{}…", truncated.trim_end())
    } else {
        head
    }
}

fn build_notify_event(task: &Task, lang: &str) -> Option<NotifyEvent> {
    let ai = ai_display_name(&task.completed_by, &task.to_ai);
    let title = if lang == "en" {
        match task.status.as_str() {
            "done" => format!("{} finished task #{}", ai, task.id),
            "failed" => format!("{} failed on task #{}", ai, task.id),
            _ => return None,
        }
    } else {
        match task.status.as_str() {
            "done" => format!("{} đã xong task #{}", ai, task.id),
            "failed" => format!("{} gặp lỗi ở task #{}", ai, task.id),
            _ => return None,
        }
    };
    Some(NotifyEvent {
        task_id: task.id,
        status: task.status.clone(),
        project_dir: task.project_dir.clone(),
        title,
        body: summarize_body(task),
    })
}

pub(crate) fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && c != '\n' && c != '\r' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

pub(crate) fn build_toast_xml(event: &NotifyEvent) -> String {
    let title = escape_xml(&event.title);
    let body = escape_xml(&event.body);
    let launch_arg = escape_xml(&format!("taskId={}", event.task_id));
    format!(
        "<toast launch=\"{launch_arg}\"><visual><binding template=\"ToastGeneric\"><text>{title}</text><text>{body}</text></binding></visual></toast>"
    )
}

fn append_test_notify_log(path: &Path, event: &NotifyEvent) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|e| format!("create notify log dir: {}", e))?;
        }
    }
    let line = serde_json::to_string(event).map_err(|e| format!("serialize notify event: {}", e))?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("open notify log: {}", e))?;
    writeln!(file, "{}", line).map_err(|e| format!("write notify log: {}", e))
}

#[cfg(windows)]
fn register_aumid_hkcu() -> Result<(), String> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, REG_DWORD, REG_SZ,
    };

    let subkey: Vec<u16> = OsStr::new(&format!(r"Software\Classes\AppUserModelId\{}", APP_USER_MODEL_ID))
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut hkey = HKEY::default();
    let rc = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(subkey.as_ptr()), &mut hkey) };
    if rc.is_err() {
        return Err(format!("RegCreateKeyW thất bại: {:?}", rc));
    }

    let name_val: Vec<u16> = OsStr::new("DisplayName").encode_wide().chain(Some(0)).collect();
    let display_data: Vec<u16> = OsStr::new("AI Handoff MCP").encode_wide().chain(Some(0)).collect();
    let display_bytes =
        unsafe { std::slice::from_raw_parts(display_data.as_ptr() as *const u8, display_data.len() * 2) };
    let rc_name = unsafe { RegSetValueExW(hkey, PCWSTR(name_val.as_ptr()), 0, REG_SZ, Some(display_bytes)) };

    let show_val: Vec<u16> = OsStr::new("ShowInSettings").encode_wide().chain(Some(0)).collect();
    let show_dword: u32 = 1;
    let show_bytes = show_dword.to_le_bytes();
    let rc_show = unsafe { RegSetValueExW(hkey, PCWSTR(show_val.as_ptr()), 0, REG_DWORD, Some(&show_bytes)) };

    unsafe {
        let _ = RegCloseKey(hkey);
    }

    if rc_name.is_err() {
        return Err(format!("Ghi DisplayName cho AppUserModelId thất bại: {:?}", rc_name));
    }
    if rc_show.is_err() {
        return Err(format!("Ghi ShowInSettings cho AppUserModelId thất bại: {:?}", rc_show));
    }
    Ok(())
}

#[cfg(windows)]
fn ensure_windows_identity() -> Result<(), String> {
    use std::sync::OnceLock;
    use windows::core::HSTRING;
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

    thread_local! {
        static COM_INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    COM_INIT.with(|done| {
        if !done.get() {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            done.set(true);
        }
    });

    static INIT: OnceLock<Result<(), String>> = OnceLock::new();
    INIT.get_or_init(|| {
        register_aumid_hkcu()?;
        let aumid = HSTRING::from(APP_USER_MODEL_ID);
        // May fail with E_FAIL if already set by the OS/launcher; ignore that benign case.
        let _ = unsafe { SetCurrentProcessExplicitAppUserModelID(&aumid) };
        Ok(())
    })
    .clone()
}

#[cfg(windows)]
fn show_winrt_toast(event: &NotifyEvent, on_activate: ActivateCallback) -> Result<ActiveToast, String> {
    use windows::core::{IInspectable, HSTRING};
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::Foundation::TypedEventHandler;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};

    ensure_windows_identity()?;

    let xml_doc = XmlDocument::new().map_err(|e| format!("XmlDocument::new: {}", e))?;
    let xml_text = HSTRING::from(build_toast_xml(event));
    xml_doc
        .LoadXml(&xml_text)
        .map_err(|e| format!("XmlDocument::LoadXml: {}", e))?;

    let toast = ToastNotification::CreateToastNotification(&xml_doc)
        .map_err(|e| format!("CreateToastNotification: {}", e))?;

    let task_id = event.task_id;
    let project_dir = event.project_dir.clone();
    let handler = TypedEventHandler::<ToastNotification, IInspectable>::new(move |_sender, _args| {
        on_activate(task_id, project_dir.clone());
        Ok(())
    });
    let token = toast
        .Activated(&handler)
        .map_err(|e| format!("ToastNotification::Activated: {}", e))?;

    let aumid = HSTRING::from(APP_USER_MODEL_ID);
    let notifier = ToastNotificationManager::CreateToastNotifierWithId(&aumid)
        .map_err(|e| format!("CreateToastNotifierWithId({}): {}", APP_USER_MODEL_ID, e))?;
    if let Err(err) = notifier.Show(&toast) {
        let _ = toast.RemoveActivated(token);
        return Err(format!("ToastNotifier::Show: {}", err));
    }

    Ok(ActiveToast { toast, token })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::{CreateTaskInput, Ending};
    use crate::storage::testing::TempDir;

    fn make_task(store: &HubStore, title: &str, to_ai: &str) -> Task {
        store
            .create_task(CreateTaskInput {
                title: title.to_string(),
                from_ai: "claude".to_string(),
                to_ai: to_ai.to_string(),
                project_dir: r"C:\Work\Demo".to_string(),
                ..CreateTaskInput::default()
            })
            .unwrap()
    }

    /// Force a distinct file signature even when a test updates hub.json rapidly.
    fn bump_mtime_and_check_no_toast(watcher: &TaskNotifyWatcher, hub: &HubStore) -> Vec<NotifyEvent> {
        let mut inner = watcher.lock();
        inner.last_mtime = None;
        inner.last_len = None;
        drop(inner);
        watcher.check_hub_file_with(hub.hub_json_path(), hub, |_| {})
    }

    #[test]
    fn seed_from_hub_suppresses_existing_terminal_tasks_on_startup() {
        let dir = TempDir::new("notify_seed");
        let hub = HubStore::new(dir.path());
        let done = make_task(&hub, "Old done", "codex");
        hub.complete_task(done.id, "codex", "old summary").unwrap();
        let failed = make_task(&hub, "Old failed", "gemini");
        hub.end_task(failed.id, "gemini", Ending::Failed, "boom").unwrap();
        let cancelled = make_task(&hub, "Old cancelled", "claude");
        hub.end_task(cancelled.id, "claude", Ending::Cancelled, "closed").unwrap();
        let pending = make_task(&hub, "Active", "chatgpt");

        let watcher = TaskNotifyWatcher::new(true, false);
        watcher.seed_from_hub(&hub);

        // Unchanged file returns nothing.
        assert!(watcher.check_hub_file_with(hub.hub_json_path(), &hub, |_| {}).is_empty());
        // Even forcing a re-read still suppresses all pre-existing terminal tasks.
        assert!(bump_mtime_and_check_no_toast(&watcher, &hub).is_empty());

        // Completing the previously pending task notifies once via AI_HANDOFF_TEST_NOTIFY_LOG.
        let log_path = dir.join("notify.jsonl");
        std::env::set_var(TEST_NOTIFY_ENV, &log_path);
        hub.complete_task(pending.id, "chatgpt", "new result").unwrap();
        {
            let mut inner = watcher.lock();
            inner.last_mtime = None;
            inner.last_len = None;
        }
        let on_activate: ActivateCallback = Arc::new(|_, _| {});
        let on_error: ErrorCallback = Arc::new(|_| {});
        let events = watcher.check_hub_file(hub.hub_json_path(), &hub, &on_activate, &on_error);
        std::env::remove_var(TEST_NOTIFY_ENV);

        assert_eq!(events.len(), 1);
        assert_eq!(events[0].task_id, pending.id);
        assert_eq!(events[0].status, "done");
        assert_eq!(events[0].title, format!("Codex đã xong task #{}", pending.id));
        assert_eq!(events[0].body, "new result");
        assert!(log_path.exists());
        let lines = fs::read_to_string(&log_path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(lines.trim()).unwrap();
        assert_eq!(parsed["taskId"], pending.id);
        assert_eq!(parsed["status"], "done");
        assert_eq!(parsed["projectDir"], r"C:\Work\Demo");
        assert_eq!(parsed["title"], format!("Codex đã xong task #{}", pending.id));
        assert_eq!(parsed["body"], "new result");
    }

    #[test]
    fn each_done_or_failed_task_notifies_at_most_once() {
        let dir = TempDir::new("notify_once");
        let hub = HubStore::new(dir.path());
        let watcher = TaskNotifyWatcher::new(true, false);
        watcher.seed_from_hub(&hub);

        let t1 = make_task(&hub, "Task 1", "claude");
        let t2 = make_task(&hub, "Task 2", "gemini");
        hub.complete_task(t1.id, "claude", "ok").unwrap();
        hub.end_task(t2.id, "gemini", Ending::Failed, "err").unwrap();

        let first = bump_mtime_and_check_no_toast(&watcher, &hub);
        assert_eq!(first.len(), 2);
        assert!(first.iter().any(|e| e.task_id == t1.id && e.title.contains("Claude đã xong task #")));
        assert!(first.iter().any(|e| e.task_id == t2.id && e.title.contains("Gemini gặp lỗi ở task #")));

        // Repeating check (even with cleared signature) must never emit duplicates.
        assert!(watcher.check_hub_file_with(hub.hub_json_path(), &hub, |_| {}).is_empty());
        assert!(bump_mtime_and_check_no_toast(&watcher, &hub).is_empty());
    }

    #[test]
    fn cancelled_and_suppressed_tasks_never_notify() {
        let dir = TempDir::new("notify_suppressed");
        let hub = HubStore::new(dir.path());
        let watcher = TaskNotifyWatcher::new(true, false);
        watcher.seed_from_hub(&hub);

        let t_cancel = make_task(&hub, "Cancel me", "codex");
        let t_suppressed = make_task(&hub, "Suppress me", "claude");
        watcher.mark_suppressed(t_suppressed.id);

        hub.end_task(t_cancel.id, "user", Ending::Cancelled, "closed").unwrap();
        hub.complete_task(t_cancel.id, "codex", "late result").unwrap();
        hub.complete_task(t_suppressed.id, "claude", "done quietly").unwrap();

        assert!(bump_mtime_and_check_no_toast(&watcher, &hub).is_empty());
    }

    #[test]
    fn disabled_notifications_suppress_and_do_not_flood_when_reenabled() {
        let dir = TempDir::new("notify_muted");
        let hub = HubStore::new(dir.path());
        let watcher = TaskNotifyWatcher::new(false, false);
        assert!(!watcher.is_enabled());
        watcher.seed_from_hub(&hub);

        let muted_task = make_task(&hub, "Finished while muted", "codex");
        hub.complete_task(muted_task.id, "codex", "quiet").unwrap();
        assert!(bump_mtime_and_check_no_toast(&watcher, &hub).is_empty());

        watcher.set_enabled(true);
        assert!(watcher.is_enabled());
        // Already seen while muted -> still suppressed after re-enabling.
        assert!(bump_mtime_and_check_no_toast(&watcher, &hub).is_empty());

        let loud_task = make_task(&hub, "Finished after unmute", "codex");
        hub.complete_task(loud_task.id, "codex", "hello").unwrap();
        let events = bump_mtime_and_check_no_toast(&watcher, &hub);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].task_id, loud_task.id);
    }

    #[test]
    fn toast_xml_escapes_special_characters_and_strips_control_chars() {
        let ev = NotifyEvent {
            task_id: 42,
            status: "done".to_string(),
            project_dir: r"C:\Work\Demo".to_string(),
            title: "Codex <done> & \"ok\"".to_string(),
            body: "a < b & 'c'\u{0007}".to_string(),
        };
        let xml = build_toast_xml(&ev);
        assert!(xml.contains("launch=\"taskId=42\""));
        assert!(xml.contains("Codex &lt;done&gt; &amp; &quot;ok&quot;"));
        assert!(xml.contains("a &lt; b &amp; &apos;c&apos;"));
        assert!(!xml.contains('\u{0007}'));
    }

    #[test]
    fn test_notify_log_writes_valid_jsonl_lines() {
        let dir = TempDir::new("notify_jsonl");
        let log = dir.join("events.jsonl");
        let e1 = NotifyEvent {
            task_id: 1,
            status: "done".to_string(),
            project_dir: r"C:\A".to_string(),
            title: "Codex đã xong task #1".to_string(),
            body: "done".to_string(),
        };
        let e2 = NotifyEvent {
            task_id: 2,
            status: "failed".to_string(),
            project_dir: r"C:\B".to_string(),
            title: "Claude gặp lỗi ở task #2".to_string(),
            body: "failed".to_string(),
        };
        append_test_notify_log(&log, &e1).unwrap();
        append_test_notify_log(&log, &e2).unwrap();

        let text = fs::read_to_string(&log).unwrap();
        let lines: Vec<serde_json::Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["taskId"], 1);
        assert_eq!(lines[1]["status"], "failed");
    }

    #[test]
    fn body_is_truncated_to_140_chars() {
        let long = "a".repeat(200);
        let task = Task {
            id: 7,
            status: "done".to_string(),
            to_ai: "codex".to_string(),
            result_summary: long,
            ..Task::default()
        };
        let ev = build_notify_event(&task, "vi").unwrap();
        assert_eq!(ev.body.chars().count(), BODY_MAX_CHARS);
        assert!(ev.body.ends_with('…'));
    }

    #[test]
    fn english_notify_titles_are_formatted_cleanly() {
        let done_task = Task {
            id: 12,
            status: "done".to_string(),
            completed_by: "chatgpt".to_string(),
            result_summary: "Finished review".to_string(),
            ..Task::default()
        };
        let done_ev = build_notify_event(&done_task, "en").unwrap();
        assert_eq!(done_ev.title, "Codex finished task #12");
        assert_eq!(done_ev.body, "Finished review");

        let failed_task = Task {
            id: 13,
            status: "failed".to_string(),
            to_ai: "claude".to_string(),
            title: "Run tests".to_string(),
            ..Task::default()
        };
        let failed_ev = build_notify_event(&failed_task, "en").unwrap();
        assert_eq!(failed_ev.title, "Claude failed on task #13");

        let watcher = TaskNotifyWatcher::new(true, true);
        watcher.set_language("EN-us");
        assert_eq!(watcher.language(), "en");
    }

    #[test]
    fn damaged_startup_seeds_first_recovered_history_before_notifying() {
        let dir = TempDir::new("notify_restore");
        let hub = HubStore::new(dir.path());
        let done = make_task(&hub, "Old done", "codex");
        let failed = make_task(&hub, "Old failed", "gemini");
        let pending = make_task(&hub, "Still active", "claude");
        hub.complete_task(done.id, "codex", "old").unwrap();
        hub.end_task(failed.id, "gemini", Ending::Failed, "old error").unwrap();
        let path = hub.hub_json_path();
        fs::copy(path, dir.join("hub.json.bak")).unwrap();
        fs::write(path, "{broken").unwrap();
        let watcher = TaskNotifyWatcher::new(true, true);
        watcher.seed_from_hub(&hub);
        assert!(bump_mtime_and_check_no_toast(&watcher, &hub).is_empty());
        hub.restore_last_good().unwrap();
        assert!(bump_mtime_and_check_no_toast(&watcher, &hub).is_empty());
        hub.complete_task(pending.id, "claude", "new").unwrap();
        let events = bump_mtime_and_check_no_toast(&watcher, &hub);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].task_id, pending.id);
        assert!(bump_mtime_and_check_no_toast(&watcher, &hub).is_empty());
    }

    #[test]
    fn watcher_skips_damaged_hub_json_without_panicking() {
        let dir = TempDir::new("notify_damaged");
        let hub = HubStore::new(dir.path());
        let watcher = TaskNotifyWatcher::new(true, false);
        watcher.seed_from_hub(&hub);

        fs::write(hub.hub_json_path(), "{broken json").unwrap();
        assert!(bump_mtime_and_check_no_toast(&watcher, &hub).is_empty());
        assert_eq!(fs::read_to_string(hub.hub_json_path()).unwrap(), "{broken json");
    }

    #[test]
    fn headless_without_test_log_skips_windows_toast() {
        assert_eq!(delivery_target(true, false), DeliveryTarget::SkippedHeadless);
        assert_eq!(delivery_target(true, true), DeliveryTarget::TestLog);
        assert_eq!(delivery_target(false, false), DeliveryTarget::WindowsToast);
        assert_eq!(delivery_target(false, true), DeliveryTarget::TestLog);

        let prev = std::env::var_os(TEST_NOTIFY_ENV);
        std::env::remove_var(TEST_NOTIFY_ENV);

        let watcher = TaskNotifyWatcher::new(true, true);
        let ev = NotifyEvent {
            task_id: 99,
            status: "done".to_string(),
            project_dir: r"C:\Work\Demo".to_string(),
            title: "Codex đã xong task #99".to_string(),
            body: "headless check".to_string(),
        };
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let errors_cb = Arc::clone(&errors);
        let on_activate: ActivateCallback = Arc::new(|_, _| {});
        let on_error: ErrorCallback = Arc::new(move |msg| errors_cb.lock().unwrap().push(msg));

        let outcome = watcher.deliver_event(&ev, &on_activate, &on_error);
        #[cfg(windows)]
        let kept = watcher.toast_keepalive.lock().unwrap().len();

        if let Some(val) = prev {
            std::env::set_var(TEST_NOTIFY_ENV, val);
        }

        assert_eq!(outcome, DeliveryTarget::SkippedHeadless);
        assert!(errors.lock().unwrap().is_empty());
        #[cfg(windows)]
        assert_eq!(kept, 0);
    }
}
