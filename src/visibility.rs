use crate::screen::{locate, monitors, position, primary, reach, string};
use serde::Serialize;
use std::time::{Duration, Instant};
use windows_sys::{
    Win32::{Foundation::HWND, Graphics::Dwm::*, UI::WindowsAndMessaging::*},
    core::w,
};

const OWNER: *const u16 = w!("vdesk-wm.hidden.1");

pub fn cloaked(id: usize) -> Option<u32> {
    let mut value = 0u32;
    unsafe {
        (DwmGetWindowAttribute(id as HWND, DWMWA_CLOAKED as u32, (&raw mut value).cast(), 4) >= 0)
            .then_some(value)
    }
}
pub fn visible(id: usize) -> bool {
    unsafe { IsWindowVisible(id as HWND) != 0 }
}
fn pid(id: usize) -> u32 {
    let mut p = 0;
    unsafe { GetWindowThreadProcessId(id as HWND, &mut p) };
    p
}
pub fn owned(id: usize) -> bool {
    unsafe {
        let p = GetPropW(id as HWND, OWNER) as usize;
        p != 0 && p == pid(id) as usize
    }
}
/// Ends the process at the numbered step so tests can cover every crash point.
#[cfg(debug_assertions)]
fn checkpoint() {
    use std::sync::{
        LazyLock,
        atomic::{AtomicU32, Ordering},
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    static LEFT: LazyLock<AtomicU32> = LazyLock::new(|| {
        AtomicU32::new(
            std::env::var("VDESK_WM_TEST_ABORT")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0),
        )
    });
    if LEFT.load(Ordering::Relaxed) > 0 && LEFT.fetch_sub(1, Ordering::Relaxed) == 1 {
        unsafe { TerminateProcess(GetCurrentProcess(), 99) };
    }
}
#[cfg(not(debug_assertions))]
fn checkpoint() {}

/// Marks the window and queues `SW_HIDE`. A window property dies with its HWND, even when the
/// numeric handle is reused. A stalled client hides once it handles messages again.
pub fn hide(id: usize) -> bool {
    let h = id as HWND;
    unsafe {
        checkpoint();
        if !visible(id) || cloaked(id) != Some(0) || SetPropW(h, OWNER, pid(id) as usize as _) == 0
        {
            return false;
        }
        checkpoint();
        if ShowWindowAsync(h, SW_HIDE) == 0 {
            RemovePropW(h, OWNER);
            return false;
        }
        checkpoint();
        true
    }
}
/// Queues the reveal and keeps the marker. A pending `SW_HIDE` may still run first.
pub fn request_show(id: usize) -> bool {
    checkpoint();
    let queued = owned(id) && unsafe { ShowWindowAsync(id as HWND, SW_SHOWNA) != 0 };
    checkpoint();
    queued
}
pub fn release(id: usize) {
    unsafe { RemovePropW(id as HWND, OWNER) };
    checkpoint();
}
pub fn windows() -> Vec<usize> {
    unsafe extern "system" fn add(h: HWND, p: isize) -> i32 {
        unsafe { (*(p as *mut Vec<usize>)).push(h as usize) };
        1
    }
    let mut ids = Vec::new();
    unsafe { EnumWindows(Some(add), (&raw mut ids) as isize) };
    ids
}
#[derive(Debug, Serialize)]
pub struct Hidden {
    pub id: usize,
    pub pid: u32,
    pub title: String,
}
impl Hidden {
    pub fn new(id: usize) -> Self {
        let mut title = [0; 512];
        // The system caches top-level captions, so this does not wait for the client.
        unsafe { GetWindowTextW(id as HWND, title.as_mut_ptr(), 512) };
        Self {
            id,
            pid: pid(id),
            title: string(&title),
        }
    }
}
pub fn summary(hidden: &[Hidden]) -> String {
    let names: Vec<_> = hidden
        .iter()
        .map(|w| format!("\"{}\" (process {}, window {})", w.title, w.pid, w.id))
        .collect();
    format!(
        "{} still hidden: {}. Run vdesk-wmctl recover after they respond.",
        hidden.len(),
        names.join(", ")
    )
}
/// Waits up to `limit` for the windows to appear and releases each one that does.
pub fn reveal(ids: Vec<usize>, limit: Duration) -> Vec<usize> {
    let start = Instant::now();
    let mut pending = ids;
    loop {
        pending.retain(|&id| {
            if visible(id) {
                release(id)
            }
            owned(id)
        });
        if pending.is_empty() || start.elapsed() >= limit {
            return pending;
        }
        std::thread::yield_now()
    }
}
/// Restores every marked window and moves it to a connected display if needed. Returns the
/// windows that did not appear in time. Those keep the marker and the queued reveal.
pub fn recover(limit: Duration) -> Vec<Hidden> {
    let displays = monitors();
    let ids: Vec<_> = windows().into_iter().filter(|&id| owned(id)).collect();
    for &id in &ids {
        request_show(id);
        if locate(position(id), &displays).is_none()
            && let Some(m) = primary(&displays)
        {
            reach(id, m.work)
        }
    }
    reveal(ids, limit).into_iter().map(Hidden::new).collect()
}
