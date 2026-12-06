#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod updater;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use config::{AppConfig, AppPrefs};
use ezgg_engine::{
    win, DisplayInfo, Engine, FrameGen, GpuInfo, HotkeyManager, ScalerKind, Settings, Stats,
    WindowInfo,
};
use serde::Serialize;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, State, WindowEvent};

/// Everything shared between the UI, the hotkey thread and the auto-scale thread.
struct Core {
    engine: Engine,
    config: Mutex<AppConfig>,
    /// Window currently being scaled (if any).
    running_hwnd: Mutex<Option<i64>>,
    /// Window the user stopped by hand: auto-scale leaves it alone until it closes.
    suppressed: Mutex<Option<i64>>,
    /// Last frame-generation mode, restored by the toggle hotkey.
    last_frame_gen: Mutex<FrameGen>,
    hotkeys: Mutex<Option<HotkeyManager>>,
    hotkey_ok: Mutex<Vec<bool>>,
}

impl Core {
    fn start(&self, hwnd: i64, settings: Option<Settings>) {
        let settings = settings.unwrap_or_else(|| {
            let exe = win::window_exe(win::hwnd_from(hwnd));
            self.config.lock().unwrap().settings_for(&exe)
        });
        if settings.frame_gen != FrameGen::Off {
            *self.last_frame_gen.lock().unwrap() = settings.frame_gen;
        }
        *self.running_hwnd.lock().unwrap() = Some(hwnd);
        self.engine.start(hwnd, settings);
    }

    /// Stop because the user asked to (suppresses auto-scale for that window).
    fn stop_by_user(&self) {
        if self.engine.is_running() {
            *self.suppressed.lock().unwrap() = *self.running_hwnd.lock().unwrap();
        }
        self.engine.stop();
        *self.running_hwnd.lock().unwrap() = None;
    }

    /// Hotkey actions, in the order of `Hotkeys::list()`.
    fn hotkey(&self, action: usize) {
        match action {
            0 => {
                if self.engine.is_running() {
                    self.stop_by_user();
                } else {
                    let hwnd = ezgg_engine::foreground_window();
                    if hwnd != 0 && !is_own_window(hwnd) {
                        // Hotkey means "now": ignore any start delay.
                        let exe = win::window_exe(win::hwnd_from(hwnd));
                        let mut s = self.config.lock().unwrap().settings_for(&exe);
                        s.delay_secs = 0;
                        *self.suppressed.lock().unwrap() = None;
                        self.start(hwnd, Some(s));
                    }
                }
            }
            1 if self.engine.is_running() => {
                let mut s = self.engine.settings();
                if s.frame_gen == FrameGen::Off {
                    let last = *self.last_frame_gen.lock().unwrap();
                    s.frame_gen = if last == FrameGen::Off {
                        FrameGen::X2
                    } else {
                        last
                    };
                } else {
                    *self.last_frame_gen.lock().unwrap() = s.frame_gen;
                    s.frame_gen = FrameGen::Off;
                }
                self.engine.update_settings(s);
            }
            2 if self.engine.is_running() => {
                const ORDER: [ScalerKind; 10] = [
                    ScalerKind::Fsr1,
                    ScalerKind::Nis,
                    ScalerKind::Lanczos,
                    ScalerKind::Bicubic,
                    ScalerKind::Anime4k,
                    ScalerKind::Xbr,
                    ScalerKind::SharpBilinear,
                    ScalerKind::Integer,
                    ScalerKind::Nearest,
                    ScalerKind::Bilinear,
                ];
                let mut s = self.engine.settings();
                let i = ORDER
                    .iter()
                    .position(|k| *k == s.scaler)
                    .unwrap_or(ORDER.len() - 1);
                s.scaler = ORDER[(i + 1) % ORDER.len()];
                self.engine.update_settings(s);
            }
            3 if self.engine.is_running() => {
                let mut s = self.engine.settings();
                let on = !(s.draw_fps || s.draw_graph);
                s.draw_fps = on;
                s.draw_graph = on;
                self.engine.update_settings(s);
            }
            _ => {}
        }
    }

    fn apply_prefs(&self, prefs: &AppPrefs) -> Vec<bool> {
        let _ = ezgg_engine::set_autostart(prefs.start_with_windows, prefs.start_minimized);
        let ok = match self.hotkeys.lock().unwrap().as_ref() {
            Some(m) => m.set(prefs.hotkeys.list()),
            None => vec![false; 4],
        };
        *self.hotkey_ok.lock().unwrap() = ok.clone();
        ok
    }
}

fn is_own_window(hwnd: i64) -> bool {
    let exe = win::window_exe(win::hwnd_from(hwnd));
    let own = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    !exe.is_empty() && exe == own
}

/// Auto-scale: when a game that has a saved profile has been in front for 2 seconds,
/// start scaling it (unless the user stopped it by hand).
fn auto_scale_loop(core: Arc<Core>) {
    let mut candidate: Option<(i64, Instant)> = None;
    loop {
        std::thread::sleep(Duration::from_millis(500));
        {
            let mut sup = core.suppressed.lock().unwrap();
            if let Some(h) = *sup {
                if !win::is_window(win::hwnd_from(h)) {
                    *sup = None;
                }
            }
        }
        if !core.config.lock().unwrap().app.auto_scale || core.engine.is_running() {
            candidate = None;
            continue;
        }
        let hwnd = ezgg_engine::foreground_window();
        if hwnd == 0 || is_own_window(hwnd) || *core.suppressed.lock().unwrap() == Some(hwnd) {
            candidate = None;
            continue;
        }
        let exe = win::window_exe(win::hwnd_from(hwnd));
        if exe.is_empty() || !core.config.lock().unwrap().has_profile(&exe) {
            candidate = None;
            continue;
        }
        match candidate {
            Some((h, since)) if h == hwnd => {
                if since.elapsed() >= Duration::from_secs(2) {
                    let mut s = core.config.lock().unwrap().settings_for(&exe);
                    s.delay_secs = 0;
                    core.start(hwnd, Some(s));
                    candidate = None;
                }
            }
            _ => candidate = Some((hwnd, Instant::now())),
        }
    }
}

#[derive(Serialize)]
struct Status {
    running: bool,
    hotkey_ok: Vec<bool>,
    stats: Stats,
}

type CoreState<'a> = State<'a, Arc<Core>>;

#[tauri::command]
fn list_windows() -> Vec<WindowInfo> {
    ezgg_engine::list_windows()
}

#[tauri::command]
fn list_displays() -> Vec<DisplayInfo> {
    ezgg_engine::list_displays()
}

#[tauri::command]
fn list_gpus() -> Vec<GpuInfo> {
    ezgg_engine::list_gpus()
}

#[tauri::command]
fn get_config(core: CoreState) -> AppConfig {
    core.config.lock().unwrap().clone()
}

#[tauri::command]
fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Save settings as the default (exe = None) or as a per-game profile.
#[tauri::command]
fn save_settings(core: CoreState, exe: Option<String>, settings: Settings) -> Result<(), String> {
    let mut cfg = core.config.lock().unwrap();
    match exe.filter(|e| !e.trim().is_empty()) {
        Some(exe) => {
            cfg.profiles.insert(exe.to_lowercase(), settings);
        }
        None => cfg.default = settings,
    }
    cfg.save()
}

#[tauri::command]
fn delete_profile(core: CoreState, exe: String) -> Result<(), String> {
    let mut cfg = core.config.lock().unwrap();
    cfg.profiles.remove(&exe.to_lowercase());
    cfg.save()
}

/// Save app preferences (autostart, tray, auto-scale, hotkeys). Returns hotkey status.
#[tauri::command]
fn save_prefs(core: CoreState, prefs: AppPrefs) -> Result<Vec<bool>, String> {
    {
        let mut cfg = core.config.lock().unwrap();
        cfg.app = prefs;
        cfg.save()?;
    }
    Ok(core.apply_prefs(&prefs))
}

#[tauri::command]
fn start_scaling(core: CoreState, hwnd: i64, settings: Option<Settings>) {
    *core.suppressed.lock().unwrap() = None;
    core.start(hwnd, settings);
}

#[tauri::command]
fn stop_scaling(core: CoreState) {
    core.stop_by_user();
}

/// Push settings to a running session (live preview while tweaking).
#[tauri::command]
fn apply_live(core: CoreState, settings: Settings) {
    if core.engine.is_running() {
        if settings.frame_gen != FrameGen::Off {
            *core.last_frame_gen.lock().unwrap() = settings.frame_gen;
        }
        core.engine.update_settings(settings);
    }
}

#[tauri::command]
fn get_status(core: CoreState) -> Status {
    Status {
        running: core.engine.is_running(),
        hotkey_ok: core.hotkey_ok.lock().unwrap().clone(),
        stats: core.engine.stats(),
    }
}

#[tauri::command]
async fn check_update() -> Result<Option<updater::UpdateInfo>, String> {
    tauri::async_runtime::spawn_blocking(updater::check)
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn install_update(app: AppHandle, url: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || updater::download_and_run(&url))
        .await
        .map_err(|e| e.to_string())??;
    app.exit(0);
    Ok(())
}

/// Open Windows Settings > Display > Graphics (per-app GPU choice for dual-GPU setups).
#[tauri::command]
fn open_graphics_settings() {
    let _ = std::process::Command::new("explorer.exe")
        .arg("ms-settings:display-advancedgraphics")
        .spawn();
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

fn main() {
    let core = Arc::new(Core {
        engine: Engine::new(),
        config: Mutex::new(AppConfig::load()),
        running_hwnd: Mutex::new(None),
        suppressed: Mutex::new(None),
        last_frame_gen: Mutex::new(FrameGen::X2),
        hotkeys: Mutex::new(None),
        hotkey_ok: Mutex::new(Vec::new()),
    });

    // Hotkeys.
    let prefs = core.config.lock().unwrap().app;
    {
        let weak = Arc::downgrade(&core);
        let (manager, ok) = HotkeyManager::start(prefs.hotkeys.list(), move |action| {
            if let Some(core) = weak.upgrade() {
                core.hotkey(action);
            }
        });
        *core.hotkeys.lock().unwrap() = Some(manager);
        *core.hotkey_ok.lock().unwrap() = ok;
    }
    let _ = ezgg_engine::set_autostart(prefs.start_with_windows, prefs.start_minimized);

    {
        let core = core.clone();
        std::thread::Builder::new()
            .name("ezgg-auto-scale".into())
            .spawn(move || auto_scale_loop(core))
            .expect("spawn auto-scale thread");
    }

    let start_hidden = std::env::args().any(|a| a == "--minimized");
    let core_for_exit = core.clone();

    tauri::Builder::default()
        .manage(core)
        .setup(move |app| {
            // Tray icon: left click opens the window, right click shows the menu.
            let open = MenuItem::with_id(app, "open", "Open EZGG Scaler", true, None::<&str>)?;
            let toggle = MenuItem::with_id(app, "toggle", "Stop scaling", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &toggle, &quit])?;
            let mut tray = TrayIconBuilder::with_id("main")
                .tooltip("EZGG Scaler")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "open" => show_main(app),
                    "toggle" => {
                        let core = app.state::<Arc<Core>>();
                        core.stop_by_user();
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            if !start_hidden {
                show_main(app.handle());
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let core = window.state::<Arc<Core>>();
                if core.config.lock().unwrap().app.close_to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            list_windows,
            list_displays,
            list_gpus,
            get_config,
            app_version,
            save_settings,
            delete_profile,
            save_prefs,
            start_scaling,
            stop_scaling,
            apply_live,
            get_status,
            check_update,
            install_update,
            open_graphics_settings
        ])
        .build(tauri::generate_context!())
        .expect("failed to start EZGG Scaler")
        .run(move |_app, event| {
            if let tauri::RunEvent::Exit = event {
                core_for_exit.engine.stop();
            }
        });
}
