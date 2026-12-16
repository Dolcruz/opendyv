//! Windows owns shortcut matching. No keyboard hook or polling.
use eframe::egui;
use std::ptr::null_mut;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use windows_sys::Win32::{
    System::Threading::GetCurrentThreadId,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

pub struct Shortcuts {
    id: u32,
    worker: Option<std::thread::JoinHandle<()>>,
    pub stop: bool,
    pub focus: bool,
    stop_pressed: Arc<AtomicBool>,
    focus_pressed: Arc<AtomicBool>,
}
impl Shortcuts {
    pub fn register(ctx: egui::Context) -> Option<Self> {
        let (send, recv) = mpsc::channel();
        let stop_pressed = Arc::new(AtomicBool::new(false));
        let focus_pressed = Arc::new(AtomicBool::new(false));
        let (s, f) = (stop_pressed.clone(), focus_pressed.clone());
        // SAFETY: the message queue and registrations are owned by this thread.
        let worker = std::thread::Builder::new()
            .name("opendyv-shortcuts".into())
            .spawn(move || unsafe {
                let mut msg = MSG::default();
                PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
                let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
                let stop = RegisterHotKey(null_mut(), 1, mods, VK_F10.into()) != 0;
                let focus = RegisterHotKey(null_mut(), 2, mods, VK_F9.into()) != 0;
                if send.send((GetCurrentThreadId(), stop, focus)).is_ok() {
                    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                        if msg.message == WM_HOTKEY {
                            match msg.wParam {
                                1 => s.store(true, Ordering::Release),
                                2 => f.store(true, Ordering::Release),
                                _ => continue,
                            }
                            ctx.request_repaint();
                        }
                    }
                }
                if stop {
                    UnregisterHotKey(null_mut(), 1);
                }
                if focus {
                    UnregisterHotKey(null_mut(), 2);
                }
            })
            .ok()?;
        let (id, stop, focus) = recv.recv().ok()?;
        Some(Self { id, worker: Some(worker), stop, focus, stop_pressed, focus_pressed })
    }
    pub fn take_stop(&self) -> bool {
        self.stop_pressed.swap(false, Ordering::AcqRel)
    }
    pub fn take_focus(&self) -> bool {
        self.focus_pressed.swap(false, Ordering::AcqRel)
    }
}
impl Drop for Shortcuts {
    fn drop(&mut self) {
        // SAFETY: only the worker queue created above receives this shutdown request.
        if unsafe { PostThreadMessageW(self.id, WM_QUIT, 0, 0) } != 0
            && let Some(thread) = self.worker.take()
        {
            let _ = thread.join();
        }
    }
}
