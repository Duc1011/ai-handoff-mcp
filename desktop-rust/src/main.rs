#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod access;
mod agy;
mod autostart;
mod backend;
mod chats;
mod connect;
mod context;
mod courier;
mod env_config;
mod hub;
mod icon;
mod messages;
mod notify;
mod pipeline;
mod process;
mod process_guard;
mod project;
mod router;
mod storage;

use backend::{find_project_root, start_http_server, AppEvent, Backend};
use process::hide_window;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::Duration;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop, EventLoopBuilder};
use tao::window::{Window, WindowBuilder};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use wry::{WebView, WebViewBuilder};

/// How long WebView2 may take to open the page. A first start on a slow computer takes a while.
const OPENING_TIMEOUT: Duration = Duration::from_secs(120);

/// What ends the wait for the window.
enum Opening {
    Finished,
    Quit,
}

fn open_external_url(url: &str) {
    let lower = url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return;
    }
    let mut cmd = Command::new("rundll32");
    cmd.args(["url.dll,FileProtocolHandler", url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    hide_window(&mut cmd);
    let _ = cmd.spawn();
}

fn main() {
    let has_flag = |flag: &str| std::env::args().skip(1).any(|a| a.eq_ignore_ascii_case(flag));
    let headless = has_flag("--headless");
    let result = if headless { run_headless() } else { run_window(has_flag("--minimized")) };
    if let Err(message) = result {
        report_start_error(&message, !headless);
        std::process::exit(1);
    }
}

fn report_start_error(message: &str, dialog: bool) {
    eprintln!("AI Handoff MCP: {}", message);
    if dialog {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("AI Handoff MCP không mở được")
            .set_description(message)
            .show();
    }
}

/// Folder of this installation, or `None` when its app is already open and was asked to come forward.
fn claim_installation() -> Result<Option<PathBuf>, String> {
    let root_dir = find_project_root();
    let data_dir_env = env_config::read_config(&root_dir.join(".env"))?.data_dir_env;
    let data_dir = env_config::resolve_data_dir(&root_dir, &data_dir_env);
    Ok((!autostart::try_focus_existing_instance(&data_dir)).then_some(root_dir))
}

/// Open the local API and note where a second launch can reach it. Returns its port.
fn open_api(backend: &Arc<Backend>) -> Result<u16, String> {
    let port = start_http_server(Arc::clone(backend))?;
    autostart::write_instance_lock(&backend.data_dir, port, &backend.focus_token)?;
    backend.start_notify_watcher(port);
    Ok(port)
}

/// Work that starts other programs: only once nothing can stop the app from opening any more.
fn start_background_work(backend: &Arc<Backend>) {
    let scanner = Arc::clone(backend);
    thread::spawn(move || scanner.scan_channels());
    if backend.should_start_server_at_launch() {
        let backend = Arc::clone(backend);
        // A failure is shown in the window together with a retry button.
        thread::spawn(move || backend.start_server());
    }
}

fn quit(backend: &Backend) {
    backend.shutdown();
    autostart::clear_instance_lock(&backend.data_dir);
}

/// The app without window, tray icon or dialogs, for automated tests (tests/integration.mjs).
/// It never writes the Windows start-up entry, the clipboard or a shortcut, and opens no AI app.
fn run_headless() -> Result<(), String> {
    let root_dir = claim_installation()?.ok_or("một cửa sổ khác của bản cài này đang mở")?;
    let (tx, events) = mpsc::channel();
    let backend = Backend::new(
        root_dir,
        true,
        Box::new(move |event| {
            let _ = tx.send(event);
        }),
    )?;
    open_api(&backend)?;
    start_background_work(&backend);
    for event in events {
        match event {
            AppEvent::ToggleServer => backend.toggle_server(),
            AppEvent::Quit => break,
            // Dropping a dialog's reply channel answers "nothing picked".
            _ => {}
        }
    }
    quit(&backend);
    Ok(())
}

/// wry waits for WebView2 while it creates the page, and never returns when WebView2 reports an error.
/// The event loop does not run yet then, so the app would stay behind unseen, deaf even to "quit",
/// and keep every later launch from opening. This thread ends it instead.
fn guard_opening(backend: Arc<Backend>, events: mpsc::Receiver<Opening>) {
    thread::spawn(move || {
        let timed_out = match events.recv_timeout(OPENING_TIMEOUT) {
            Ok(Opening::Quit) => false,
            Err(mpsc::RecvTimeoutError::Timeout) => true,
            Ok(Opening::Finished) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
        };
        // Also gives up the claim on this installation, so that the app can be opened again.
        quit(&backend);
        if timed_out {
            report_start_error(
                "WebView2 không mở được giao diện sau 2 phút. Hãy mở lại app. Nếu vẫn vậy, hãy cài lại Microsoft Edge WebView2 Runtime.",
                true,
            );
        }
        std::process::exit(i32::from(timed_out));
    });
}

fn open_window(event_loop: &EventLoop<AppEvent>, port: u16, start_minimized: bool) -> Result<(Window, WebView), String> {
    let window = WindowBuilder::new()
        .with_title("AI Handoff MCP")
        .with_inner_size(LogicalSize::new(1180.0, 820.0))
        .with_min_inner_size(LogicalSize::new(820.0, 560.0))
        .with_visible(!start_minimized)
        .with_window_icon(icon::load_window_icon())
        .build(event_loop)
        .map_err(|e| format!("Không tạo được cửa sổ: {}", e))?;

    let webview = WebViewBuilder::new()
        .with_url(format!("http://127.0.0.1:{}/", port))
        // A hidden window takes no focus. wry would even fail if WebView2 refused to give it.
        .with_focused(!start_minimized)
        .with_new_window_req_handler(|target_url| {
            open_external_url(&target_url);
            false
        })
        .build(&window)
        .map_err(|e| format!("Không mở được giao diện. Hãy kiểm tra Microsoft Edge WebView2 Runtime. ({})", e))?;
    if start_minimized {
        let _ = webview.set_visible(false);
    }
    Ok((window, webview))
}

/// Labels for the system tray menu matching the active language and server state.
fn tray_labels(lang: &str, server_active: bool) -> (&'static str, &'static str, &'static str) {
    if lang == "en" {
        (
            "Open window",
            if server_active { "Stop Local MCP" } else { "Start Local MCP" },
            "Quit",
        )
    } else {
        (
            "Mở cửa sổ",
            if server_active { "Dừng Local MCP" } else { "Khởi động Local MCP" },
            "Thoát hẳn",
        )
    }
}

fn run_window(start_minimized: bool) -> Result<(), String> {
    let Some(root_dir) = claim_installation()? else {
        return Ok(());
    };
    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let notify_proxy = proxy.clone();
    let (opening, opening_events) = mpsc::channel();
    let quit_early = opening.clone();
    let backend = Backend::new(
        root_dir,
        false,
        Box::new(move |event| {
            if matches!(event, AppEvent::Quit) {
                let _ = quit_early.send(Opening::Quit);
            }
            let _ = notify_proxy.send_event(event);
        }),
    )?;
    let port = open_api(&backend)?;

    guard_opening(Arc::clone(&backend), opening_events);
    let opened = open_window(&event_loop, port, start_minimized);
    let _ = opening.send(Opening::Finished);
    let (window, webview) = opened?;
    backend.window_opened();

    let mut current_lang = backend.current_language();
    let (open_label, toggle_label, quit_label) = tray_labels(&current_lang, false);
    let tray_menu = Menu::new();
    let item_open = MenuItem::new(open_label, true, None);
    let item_toggle = MenuItem::new(toggle_label, true, None);
    let item_quit = MenuItem::new(quit_label, true, None);
    let (open_id, toggle_id, quit_id) = (item_open.id().clone(), item_toggle.id().clone(), item_quit.id().clone());
    let _ = tray_menu.append_items(&[&item_open, &item_toggle, &PredefinedMenuItem::separator(), &item_quit]);

    let tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(tray_menu))
        .with_tooltip("AI Handoff MCP")
        .with_icon(icon::load_tray_icon().ok_or("Không đọc được biểu tượng khay hệ thống")?)
        .with_menu_on_left_click(false)
        .build();
    // Windows refuses the icon while there is no taskbar, for example when Explorer is restarting.
    // The app then works without it, but must stay reachable through its window.
    if let Err(e) = &tray_icon {
        backend.log(&format!("Không tạo được biểu tượng khay hệ thống ({}). Đóng cửa sổ sẽ chỉ thu nhỏ app.", e));
        window.set_visible(true);
    }

    // Forward tray events into the window's event loop.
    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        if event.id == open_id {
            let _ = menu_proxy.send_event(AppEvent::ShowWindow);
        } else if event.id == toggle_id {
            let _ = menu_proxy.send_event(AppEvent::ToggleServer);
        } else if event.id == quit_id {
            let _ = menu_proxy.send_event(AppEvent::Quit);
        }
    }));
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| match event {
        TrayIconEvent::DoubleClick { button: MouseButton::Left, .. }
        | TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } => {
            let _ = proxy.send_event(AppEvent::ShowWindow);
        }
        _ => {}
    }));

    start_background_work(&backend);
    let mut page_visible = !start_minimized;
    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => {
                // The server keeps running; the tray icon brings the window back.
                if tray_icon.is_ok() {
                    window.set_visible(false);
                } else {
                    window.set_minimized(true);
                }
            }
            Event::UserEvent(user_event) => match user_event {
                AppEvent::ShowWindow | AppEvent::FocusWindow => {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                }
                AppEvent::ToggleServer => backend.toggle_server(),
                AppEvent::ServerStateChanged => {
                    let active = backend.is_server_active();
                    item_toggle.set_text(tray_labels(&current_lang, active).1);
                }
                AppEvent::LanguageChanged(lang) => {
                    current_lang = lang;
                    let (open_label, toggle_label, quit_label) =
                        tray_labels(&current_lang, backend.is_server_active());
                    item_open.set_text(open_label);
                    item_toggle.set_text(toggle_label);
                    item_quit.set_text(quit_label);
                }
                AppEvent::OpenUrl(url) => open_external_url(&url),
                AppEvent::PickFolder { title, reply_tx } => {
                    let picked = rfd::FileDialog::new().set_title(title).set_parent(&window).pick_folder();
                    let _ = reply_tx.send(picked);
                }
                AppEvent::PickImages { title, filter_name, start_dir, reply_tx } => {
                    let mut dialog = rfd::FileDialog::new()
                        .set_title(title)
                        .add_filter(filter_name, &["png", "jpg", "jpeg", "webp", "gif"])
                        .set_parent(&window);
                    if let Some(dir) = start_dir {
                        dialog = dialog.set_directory(dir);
                    }
                    let _ = reply_tx.send(dialog.pick_files().unwrap_or_default());
                }
                AppEvent::Quit => {
                    // Ending a CLI and saving its task can take a moment.
                    window.set_visible(false);
                    quit(&backend);
                    *control_flow = ControlFlow::Exit;
                }
            },
            Event::LoopDestroyed => quit(&backend),
            _ => {}
        }
        // Tell the page when nobody can see it, so that it stops asking for updates so often.
        let visible = window.is_visible() && !window.is_minimized();
        if visible != page_visible {
            page_visible = visible;
            let _ = webview.set_visible(visible);
            if visible {
                let _ = webview.focus();
            }
        }
    });
}
