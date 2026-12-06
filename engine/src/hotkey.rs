//! Global hotkey (Ctrl + Alt + S), same default as Lossless Scaling.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

/// Listen for Ctrl+Alt+S on a background thread and call `on_press` each time.
/// Returns false if another app already owns the hotkey.
pub fn spawn_hotkey<F: Fn() + Send + 'static>(on_press: F) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("ezgg-scaler-hotkey".into())
        .spawn(move || unsafe {
            let ok = RegisterHotKey(
                HWND::default(),
                1,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                'S' as u32,
            )
            .is_ok();
            let _ = tx.send(ok);
            if !ok {
                return;
            }
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
                if msg.message == WM_HOTKEY {
                    on_press();
                }
            }
        })
        .expect("spawn hotkey thread");
    rx.recv().unwrap_or(false)
}
