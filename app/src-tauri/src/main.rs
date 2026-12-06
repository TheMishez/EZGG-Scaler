#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;

use std::sync::{Arc, Mutex};

use config::AppConfig;
use ezgg_engine::{win, DisplayInfo, Engine, GpuInfo, Settings, Stats, WindowInfo};
use serde::Serialize;
use tauri::State;

struct AppState {
    engine: Arc<Engine>,
    config: Arc<Mutex<AppConfig>>,
    hotkey_ok: bool,
}

#[derive(Serialize)]
struct Status {
    running: bool,
    hotkey_ok: bool,
    stats: Stats,
}

/// Start scaling `hwnd`, using that game's profile unless `settings` is given.
fn start_with_profile(
    engine: &Engine,
    config: &Mutex<AppConfig>,
    hwnd: i64,
    settings: Option<Settings>,
) {
    let settings = settings.unwrap_or_else(|| {
        let exe = win::window_exe(win::hwnd_from(hwnd));
        config.lock().unwrap().settings_for(&exe)
    });
    engine.start(hwnd, settings);
}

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
fn get_config(state: State<AppState>) -> AppConfig {
    state.config.lock().unwrap().clone()
}

/// Save settings as the default (exe = None) or as a per-game profile.
#[tauri::command]
fn save_settings(
    state: State<AppState>,
    exe: Option<String>,
    settings: Settings,
) -> Result<(), String> {
    let mut cfg = state.config.lock().unwrap();
    match exe.filter(|e| !e.trim().is_empty()) {
        Some(exe) => {
            cfg.profiles.insert(exe.to_lowercase(), settings);
        }
        None => cfg.default = settings,
    }
    cfg.save()
}

#[tauri::command]
fn delete_profile(state: State<AppState>, exe: String) -> Result<(), String> {
    let mut cfg = state.config.lock().unwrap();
    cfg.profiles.remove(&exe.to_lowercase());
    cfg.save()
}

#[tauri::command]
fn start_scaling(state: State<AppState>, hwnd: i64, settings: Option<Settings>) {
    start_with_profile(&state.engine, &state.config, hwnd, settings);
}

#[tauri::command]
fn stop_scaling(state: State<AppState>) {
    state.engine.stop();
}

/// Push settings to a running session (live preview while tweaking).
#[tauri::command]
fn apply_live(state: State<AppState>, settings: Settings) {
    if state.engine.is_running() {
        state.engine.update_settings(settings);
    }
}

#[tauri::command]
fn get_status(state: State<AppState>) -> Status {
    Status {
        running: state.engine.is_running(),
        hotkey_ok: state.hotkey_ok,
        stats: state.engine.stats(),
    }
}

fn main() {
    let engine = Arc::new(Engine::new());
    let config = Arc::new(Mutex::new(AppConfig::load()));

    // Ctrl+Alt+S: scale whatever window is in front, or stop if already scaling.
    let hotkey_ok = {
        let engine = engine.clone();
        let config = config.clone();
        ezgg_engine::spawn_hotkey(move || {
            if engine.is_running() {
                engine.stop();
            } else {
                let hwnd = ezgg_engine::foreground_window();
                if hwnd != 0 {
                    // Hotkey means "now": ignore any start delay.
                    let exe = win::window_exe(win::hwnd_from(hwnd));
                    let mut s = config.lock().unwrap().settings_for(&exe);
                    s.delay_secs = 0;
                    start_with_profile(&engine, &config, hwnd, Some(s));
                }
            }
        })
    };

    let engine_for_exit = engine.clone();
    tauri::Builder::default()
        .manage(AppState {
            engine,
            config,
            hotkey_ok,
        })
        .invoke_handler(tauri::generate_handler![
            list_windows,
            list_displays,
            list_gpus,
            get_config,
            save_settings,
            delete_profile,
            start_scaling,
            stop_scaling,
            apply_live,
            get_status
        ])
        .build(tauri::generate_context!())
        .expect("failed to start EZGG Scaler")
        .run(move |_app, event| {
            if let tauri::RunEvent::Exit = event {
                engine_for_exit.stop();
            }
        });
}
