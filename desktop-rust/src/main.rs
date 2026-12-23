#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autostart;
mod backend;
mod context;
mod env_config;
mod hub;
mod icon;
mod pipeline;
mod router;

use backend::{find_project_root, hide_window, start_http_server, AppEvent, Backend};
use env_config::{read_config_from_env_file, write_env_config};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tao::window::WindowBuilder;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use wry::WebViewBuilder;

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
    let start_minimized = std::env::args().any(|a| a.eq_ignore_ascii_case("--minimized"));
    let root_dir = find_project_root();
    let data_dir = root_dir.join("data");

    // Single-instance check: if an instance is already alive, focus it and exit silently.
    if autostart::try_focus_existing_instance(&data_dir) {
        return;
    }

    let event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    let notify_proxy = proxy.clone();
    let backend: Arc<Backend> = match Backend::new(
        root_dir,
        Box::new(move |ev| {
            let _ = notify_proxy.send_event(ev);
        }),
    ) {
        Ok(b) => b,
        Err(err) => {
            eprintln!("Fatal init error: {}", err);
            return;
        }
    };

    let port = match start_http_server(Arc::clone(&backend)) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("Fatal HTTP server error: {}", err);
            return;
        }
    };

    let _ = autostart::write_instance_lock(&backend.data_dir, port, &backend.focus_token);

    // First-run Windows autostart registration & conditional silent Local MCP startup
    let mut cfg = read_config_from_env_file(&backend.env_file);
    if !cfg.autostart_initialized {
        let exe_path = backend.preferred_exe_path();
        if autostart::set_autostart(&exe_path, true).is_ok() {
            cfg.autostart_initialized = true;
            let _ = write_env_config(&backend.env_file, &cfg, false);
        }
    }

    let has_active_project = cfg
        .active_project
        .as_deref()
        .map(|p| !p.trim().is_empty() && Path::new(p).is_dir())
        .unwrap_or(false);
    let should_autostart_server = cfg.autostart_server && has_active_project;

    let win_icon = icon::load_window_icon();
    let tray_icon_img = icon::load_tray_icon().expect("Failed to create tray icon");

    let window = WindowBuilder::new()
        .with_title("AI Handoff MCP")
        .with_inner_size(LogicalSize::new(1180.0, 820.0))
        .with_min_inner_size(LogicalSize::new(820.0, 560.0))
        .with_visible(!start_minimized)
        .with_window_icon(win_icon)
        .build(&event_loop)
        .expect("Failed to create main window");

    let url = format!("http://127.0.0.1:{}/", port);
    let _webview = WebViewBuilder::new()
        .with_url(&url)
        .with_new_window_req_handler(|target_url| {
            open_external_url(&target_url);
            false
        })
        .build(&window)
        .expect("Failed to build WebView2");

    // System Tray Menu
    let tray_menu = Menu::new();
    let item_open = MenuItem::new("Mở cửa sổ", true, None);
    let item_toggle = MenuItem::new("Khởi động Local MCP", true, None);
    let item_sep = PredefinedMenuItem::separator();
    let item_quit = MenuItem::new("Thoát hẳn", true, None);

    let open_id = item_open.id().clone();
    let toggle_id = item_toggle.id().clone();
    let quit_id = item_quit.id().clone();

    let _ = tray_menu.append(&item_open);
    let _ = tray_menu.append(&item_toggle);
    let _ = tray_menu.append(&item_sep);
    let _ = tray_menu.append(&item_quit);

    let _tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(tray_menu))
        .with_tooltip("AI Handoff MCP")
        .with_icon(tray_icon_img)
        .with_menu_on_left_click(false)
        .build()
        .expect("Failed to create system tray icon");

    // Forward tray menu events into tao event loop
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

    // Forward tray icon click / double-click into tao event loop
    let tray_proxy = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| match event {
        TrayIconEvent::DoubleClick {
            button: MouseButton::Left,
            ..
        }
        | TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } => {
            let _ = tray_proxy.send_event(AppEvent::ShowWindow);
        }
        _ => {}
    }));

    // Auto-start Local MCP server silently ONLY when active_project is already set and exists
    if should_autostart_server {
        let b = Arc::clone(&backend);
        thread::spawn(move || {
            let _ = b.start_server();
        });
    }

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                // Minimize to System Tray instead of killing the server
                window.set_visible(false);
            }
            Event::UserEvent(user_event) => match user_event {
                AppEvent::ShowWindow | AppEvent::FocusWindow => {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                }
                AppEvent::ToggleServer => {
                    if backend.is_server_active() {
                        let b = Arc::clone(&backend);
                        thread::spawn(move || {
                            b.stop_server();
                        });
                    } else {
                        let b = Arc::clone(&backend);
                        thread::spawn(move || {
                            let _ = b.start_server();
                        });
                    }
                }
                AppEvent::ServerStateChanged => {
                    if backend.is_server_active() {
                        item_toggle.set_text("Dừng Local MCP");
                    } else {
                        item_toggle.set_text("Khởi động Local MCP");
                    }
                }
                AppEvent::PickFolder { reply_tx } => {
                    let picked = rfd::FileDialog::new()
                        .set_title("Chọn thư mục dự án cho AI Handoff MCP")
                        .set_parent(&window)
                        .pick_folder();
                    let _ = reply_tx.send(picked);
                }
                AppEvent::PickImages { reply_tx } => {
                    let picked = rfd::FileDialog::new()
                        .set_title("Chọn hình ảnh đính kèm")
                        .add_filter("Hình ảnh", &["png", "jpg", "jpeg", "webp", "gif"])
                        .set_parent(&window)
                        .pick_files()
                        .unwrap_or_default();
                    let _ = reply_tx.send(picked);
                }
                AppEvent::Quit => {
                    autostart::clear_instance_lock(&backend.data_dir);
                    backend.shutdown();
                    *control_flow = ControlFlow::Exit;
                }
            },
            Event::LoopDestroyed => {
                autostart::clear_instance_lock(&backend.data_dir);
                backend.shutdown();
            }
            _ => {}
        }
    });
}
