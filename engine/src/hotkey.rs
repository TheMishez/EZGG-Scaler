//! Global hotkeys on a dedicated thread. Bindings can be changed at any time.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP, WM_HOTKEY,
};

/// A key combination. `key` is a Windows virtual-key code; 0 means "not bound".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Hotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub key: u32,
}

impl Hotkey {
    pub const fn ctrl_alt(key: char) -> Self {
        Self {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            key: key as u32,
        }
    }

    fn modifiers(&self) -> HOT_KEY_MODIFIERS {
        let mut m = MOD_NOREPEAT;
        if self.ctrl {
            m |= MOD_CONTROL;
        }
        if self.alt {
            m |= MOD_ALT;
        }
        if self.shift {
            m |= MOD_SHIFT;
        }
        if self.win {
            m |= MOD_WIN;
        }
        m
    }
}

const WM_REBIND: u32 = WM_APP + 1;

/// Owns the hotkey thread. `on_press(i)` is called with the index of the binding.
pub struct HotkeyManager {
    thread_id: u32,
    to_thread: Mutex<Sender<Vec<Hotkey>>>,
    from_thread: Mutex<Receiver<Vec<bool>>>,
}

impl HotkeyManager {
    /// Start listening. Returns the manager and whether each binding registered
    /// (false = another app already uses that combination).
    pub fn start<F: Fn(usize) + Send + 'static>(
        keys: Vec<Hotkey>,
        on_press: F,
    ) -> (Self, Vec<bool>) {
        let (to_tx, to_rx) = channel::<Vec<Hotkey>>();
        let (from_tx, from_rx) = channel::<Vec<bool>>();
        let (id_tx, id_rx) = channel::<u32>();
        std::thread::Builder::new()
            .name("ezgg-scaler-hotkeys".into())
            .spawn(move || unsafe {
                // Make sure this thread has a message queue before anyone posts to it.
                let mut msg = MSG::default();
                let _ = PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_NOREMOVE);
                let _ = id_tx.send(GetCurrentThreadId());

                let mut count = 0usize;
                let register = |keys: &[Hotkey], count: &mut usize| -> Vec<bool> {
                    for id in 0..*count {
                        let _ = UnregisterHotKey(HWND::default(), id as i32 + 1);
                    }
                    *count = keys.len();
                    keys.iter()
                        .enumerate()
                        .map(|(i, k)| {
                            k.key == 0
                                || RegisterHotKey(
                                    HWND::default(),
                                    i as i32 + 1,
                                    k.modifiers(),
                                    k.key,
                                )
                                .is_ok()
                        })
                        .collect()
                };

                if let Ok(first) = to_rx.recv() {
                    let _ = from_tx.send(register(&first, &mut count));
                }
                while GetMessageW(&mut msg, HWND::default(), 0, 0).0 > 0 {
                    if msg.message == WM_HOTKEY {
                        let id = msg.wParam.0;
                        if id >= 1 {
                            on_press(id - 1);
                        }
                    } else if msg.message == WM_REBIND {
                        while let Ok(keys) = to_rx.try_recv() {
                            let _ = from_tx.send(register(&keys, &mut count));
                        }
                    }
                }
            })
            .expect("spawn hotkey thread");

        let thread_id = id_rx.recv().unwrap_or(0);
        let _ = to_tx.send(keys);
        let ok = from_rx.recv().unwrap_or_default();
        (
            Self {
                thread_id,
                to_thread: Mutex::new(to_tx),
                from_thread: Mutex::new(from_rx),
            },
            ok,
        )
    }

    /// Replace all bindings. Returns which ones registered.
    pub fn set(&self, keys: Vec<Hotkey>) -> Vec<bool> {
        let n = keys.len();
        if self.to_thread.lock().unwrap().send(keys).is_err() {
            return vec![false; n];
        }
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_REBIND, WPARAM(0), LPARAM(0));
        }
        self.from_thread
            .lock()
            .unwrap()
            .recv()
            .unwrap_or_else(|_| vec![false; n])
    }
}

/// Start (or stop) EZGG Scaler with Windows via HKCU\...\Run.
pub fn set_autostart(enabled: bool, minimized: bool) -> Result<(), String> {
    use windows::core::w;
    use windows::Win32::System::Registry::{
        RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ,
    };
    let run_key = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name = w!("EZGG Scaler");
    unsafe {
        if enabled {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let mut cmd = format!("\"{}\"", exe.display());
            if minimized {
                cmd.push_str(" --minimized");
            }
            let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                run_key,
                name,
                REG_SZ.0,
                Some(wide.as_ptr() as *const _),
                (wide.len() * 2) as u32,
            )
            .ok()
            .map_err(|e| e.message().to_string())
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, run_key, name);
            Ok(())
        }
    }
}
