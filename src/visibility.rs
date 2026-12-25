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

// A window property dies with its HWND, even when the numeric handle is reused.
pub fn hide(id: usize) -> bool {
    let h = id as HWND;
    unsafe {
        if !visible(id)
            || cloaked(id) != Some(0)
            || IsHungAppWindow(h) != 0
            || SetPropW(h, OWNER, pid(id) as usize as _) == 0
        {
            return false;
        }
        if ShowWindowAsync(h, SW_HIDE) == 0 {
            RemovePropW(h, OWNER);
            return false;
        }
        true
    }
}
pub fn restore(id: usize) -> bool {
    if !owned(id) {
        return false;
    }
    let h = id as HWND;
    unsafe {
        // A rapid reversal can arrive while SW_HIDE is still in the target queue.
        // Queue the inverse even when WS_VISIBLE has not changed yet.
        if ShowWindowAsync(h, SW_SHOWNA) == 0 {
            return false;
        }
        let start = Instant::now();
        while !visible(id) && start.elapsed() < Duration::from_millis(60) {
            std::thread::yield_now()
        }
        if !visible(id) {
            return false;
        }
        RemovePropW(h, OWNER);
        true
    }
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
pub fn recover() -> usize {
    windows()
        .into_iter()
        .filter(|&id| owned(id) && !restore(id))
        .count()
}
