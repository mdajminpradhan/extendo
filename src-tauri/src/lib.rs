mod config;
mod logging;
mod native;
mod net;
mod peer;
mod server;
mod state;
mod streamer;

use config::{DisplayKind, General, Quality};
use serde_json::{json, Value};
use state::{lock, App};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, RunEvent, State, WindowEvent};
use tracing::info;

type AppState<'a> = State<'a, Arc<App>>;

#[tauri::command(async)]
fn get_state(app: AppState) -> Value {
    let online = native::list_displays();
    let cfg = lock(&app.cfg).clone();
    let displays: Vec<Value> = cfg
        .displays
        .iter()
        .map(|d| {
            let cg = app.cg_id(&d.id);
            let od = cg.and_then(|c| online.iter().find(|o| o.id == c));
            let urls = state::viewer_urls(&app, &d.id);
            let qr = urls.first().map(|u| app.qr_svg(u)).unwrap_or_default();
            let status = app.streamer(&d.id).map(|s| serde_json::to_value(&*lock(&s.status)).unwrap_or(Value::Null));
            json!({
                "config": d,
                "slot": d.slot,
                "cgId": cg,
                "online": od.is_some(),
                "asleep": od.map(|o| o.asleep).unwrap_or(false),
                "pixelWidth": od.map(|o| o.pixel_width),
                "pixelHeight": od.map(|o| o.pixel_height),
                "urls": urls,
                "qr": qr,
                "status": status,
            })
        })
        .collect();
    let added: Vec<u32> = cfg.displays.iter().filter(|d| d.kind == DisplayKind::Physical).map(|d| d.physical_id).collect();
    let physical: Vec<_> = online.iter().filter(|o| !o.is_virtual && !added.contains(&o.id)).collect();
    let errors: Vec<_> = lock(&app.errors).iter().cloned().collect();
    json!({
        "permission": native::screen_permission(),
        "vdAvailable": native::vd_available(),
        "platform": std::env::consts::OS,
        "version": env!("CARGO_PKG_VERSION"),
        "driverProblem": driver_problem(),
        "hostname": lock(&app.hostname).clone(),
        "ips": lock(&app.ips).clone(),
        "port": app.port.load(Ordering::Relaxed),
        "general": cfg.general,
        "loginItem": native::login_item_status(),
        "errors": errors,
        "displays": displays,
        "physical": physical,
        "logDir": log_dir().display().to_string(),
    })
}

/// Why the display driver can't be installed here (Windows only).
fn driver_problem() -> Option<String> {
    #[cfg(windows)]
    return native::setup::unsupported();
    #[cfg(not(windows))]
    None
}

/// Windows: install or repair the display driver, then bring the displays back.
#[tauri::command(async)]
fn install_driver(app: AppState) -> Result<(), String> {
    #[cfg(windows)]
    native::setup::run_elevated()?;
    let ids: Vec<String> = lock(&app.cfg).displays.iter().map(|d| d.id.clone()).collect();
    app.maintain();
    for id in ids {
        if let Err(e) = app.turn_on(&id) {
            app.report_error(e);
        }
    }
    Ok(())
}

#[tauri::command(async)]
fn turn_on(app: AppState, id: String) -> Result<(), String> {
    app.turn_on(&id)
}

#[tauri::command(async)]
fn create_display(app: AppState, name: String, width: u32, height: u32, refresh: u32, hidpi: bool) -> Result<String, String> {
    app.create_virtual(name, width, height, refresh, hidpi)
}

#[tauri::command(async)]
fn update_display(app: AppState, id: String, name: String, width: u32, height: u32, refresh: u32, hidpi: bool) -> Result<(), String> {
    app.update_display(&id, name, width, height, refresh, hidpi)
}

#[tauri::command(async)]
fn remove_display(app: AppState, id: String) {
    app.remove(&id)
}

#[tauri::command(async)]
fn set_enabled(app: AppState, id: String, enabled: bool) {
    app.set_enabled(&id, enabled)
}

#[tauri::command(async)]
fn set_quality(app: AppState, id: String, quality: Quality) {
    app.set_quality(&id, quality)
}

#[tauri::command(async)]
fn add_physical(app: AppState, cg_id: u32) -> Result<String, String> {
    app.add_physical(cg_id)
}

#[tauri::command(async)]
fn match_viewer(app: AppState, display_id: String, peer: u64) -> Result<(), String> {
    let s = app.streamer(&display_id).ok_or("unknown display")?;
    s.tx.send(streamer::Ctrl::MatchRequest { peer }).map_err(|e| e.to_string())
}

#[tauri::command(async)]
fn set_general(app: AppState, general: General) {
    app.set_general(general)
}

#[tauri::command(async)]
fn clear_errors(app: AppState) {
    lock(&app.errors).clear();
}

#[tauri::command(async)]
fn request_permission() -> bool {
    native::request_screen_permission()
}

#[tauri::command(async)]
fn open_permission_settings() {
    native::open_privacy_settings()
}

#[tauri::command(async)]
fn open_logs() {
    native::open_path(&log_dir().display().to_string())
}

#[tauri::command(async)]
fn open_url(url: String) {
    if url.starts_with("http://") {
        native::open_path(&url)
    }
}

#[cfg(windows)]
fn log_dir() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from).unwrap_or_else(std::env::temp_dir).join("Extendo").join("logs")
}

#[cfg(windows)]
pub fn windows_cli() -> Option<i32> {
    native::setup::cli()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn log_dir() -> std::path::PathBuf {
    std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default().join(".local/state/extendo")
}

#[cfg(target_os = "macos")]
fn log_dir() -> std::path::PathBuf {
    std::env::var_os("HOME").map(std::path::PathBuf::from).unwrap_or_default().join("Library/Logs/Extendo")
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

pub fn run() {
    logging::init(&log_dir());
    info!(version = env!("CARGO_PKG_VERSION"), arch = std::env::consts::ARCH, "Extendo starting");
    std::panic::set_hook(Box::new(|p| tracing::error!(panic = %p, "Extendo crashed")));

    let builder = tauri::Builder::default();
    // Starting Extendo again brings the running one to the front.
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| show_main(app)));
    let app = builder
        .invoke_handler(tauri::generate_handler![
            get_state,
            create_display,
            install_driver,
            turn_on,
            update_display,
            remove_display,
            set_enabled,
            set_quality,
            add_physical,
            match_viewer,
            set_general,
            clear_errors,
            request_permission,
            open_permission_settings,
            open_logs,
            open_url
        ])
        .setup(|tauri_app| {
            let dir = tauri_app.path().app_data_dir()?;
            let app = App::new(config::Store::new(&dir));
            tauri_app.manage(app.clone());
            // Windows can take seconds to bring up a display; don't keep the window waiting.
            #[cfg(windows)]
            std::thread::spawn({
                let app = app.clone();
                move || app.restore()
            });
            #[cfg(not(windows))]
            app.restore();
            // The window starts hidden so that a login start stays out of the way.
            if !std::env::args().any(|a| a == "--hidden") {
                show_main(tauri_app.handle());
            }

            let a2 = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = server::start(a2.clone()).await {
                    a2.report_error(e);
                }
                let mut t = tokio::time::interval(std::time::Duration::from_secs(5));
                loop {
                    t.tick().await;
                    let a3 = a2.clone();
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        a3.refresh_network();
                        a3.maintain();
                    })
                    .await;
                }
            });

            let open = MenuItem::with_id(tauri_app, "open", "Open Extendo", true, None::<&str>)?;
            let quit = MenuItem::with_id(tauri_app, "quit", "Quit Extendo", true, Some("CmdOrCtrl+Q"))?;
            let menu = Menu::with_items(tauri_app, &[&open, &PredefinedMenuItem::separator(tauri_app)?, &quit])?;
            #[cfg(target_os = "macos")]
            let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
            #[cfg(not(target_os = "macos"))]
            let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))?;
            TrayIconBuilder::with_id("tray")
                .icon(icon)
                .icon_as_template(cfg!(target_os = "macos"))
                // Windows users expect a click to open the app, and a right click to show the menu.
                .show_menu_on_left_click(!cfg!(windows))
                .on_tray_icon_event(|tray, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                        if cfg!(windows) {
                            show_main(tray.app_handle());
                        }
                    }
                })
                .tooltip("Extendo")
                .menu(&menu)
                .on_menu_event(|app, e| match e.id().as_ref() {
                    "open" => show_main(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .build(tauri_app)?;
            Ok(())
        })
        .on_window_event(|w, e| {
            // Closing the window keeps Extendo running in the menu bar.
            if let WindowEvent::CloseRequested { api, .. } = e {
                api.prevent_close();
                let _ = w.hide();
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building Extendo");

    app.run(|handle, event| match event {
        RunEvent::Exit => {
            if let Some(a) = handle.try_state::<Arc<App>>() {
                a.shutdown();
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => show_main(handle),
        _ => {}
    });
}
