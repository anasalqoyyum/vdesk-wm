use crate::{ipc::wide, layout::Rect, visibility::visible};
use serde::{Deserialize, Serialize};
use std::{
    mem::zeroed,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    UI::WindowsAndMessaging::*,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    pub name: String,
    /// Device interface path. Windows can give the same display another name after a reconnect.
    pub id: String,
    pub work: Rect,
    pub full: Rect,
    pub primary: bool,
}
pub fn rect(r: RECT) -> Rect {
    Rect {
        x: r.left,
        y: r.top,
        w: r.right - r.left,
        h: r.bottom - r.top,
    }
}
pub fn string(s: &[u16]) -> String {
    String::from_utf16_lossy(s.split(|c| *c == 0).next().unwrap())
}
fn interface(name: &str) -> Option<String> {
    unsafe {
        let mut device: DISPLAY_DEVICEW = zeroed();
        device.cb = size_of::<DISPLAY_DEVICEW>() as _;
        let found = EnumDisplayDevicesW(
            wide(name).as_ptr(),
            0,
            &mut device,
            EDD_GET_DEVICE_INTERFACE_NAME,
        ) != 0;
        Some(string(&device.DeviceID)).filter(|id| found && !id.is_empty())
    }
}
pub fn monitors() -> Vec<Monitor> {
    // Debug builds can simulate display changes without touching the real ones.
    #[cfg(debug_assertions)]
    if let Some(file) = std::env::var_os("VDESK_WM_TEST_MONITORS") {
        let text = std::fs::read_to_string(file).expect("simulated monitors");
        return serde_json::from_str(&text).expect("simulated monitors");
    }
    unsafe extern "system" fn collect(h: HMONITOR, _: HDC, _: *mut RECT, p: isize) -> i32 {
        unsafe {
            let mut info: MONITORINFOEXW = zeroed();
            info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as _;
            if GetMonitorInfoW(h, &mut info.monitorInfo) != 0 {
                let name = string(&info.szDevice);
                (*(p as *mut Vec<Monitor>)).push(Monitor {
                    id: interface(&name).unwrap_or_else(|| name.clone()),
                    name,
                    work: rect(info.monitorInfo.rcWork),
                    full: rect(info.monitorInfo.rcMonitor),
                    primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
                })
            }
            1
        }
    }
    let mut v: Vec<Monitor> = vec![];
    unsafe { EnumDisplayMonitors(null_mut(), null(), Some(collect), (&raw mut v) as _) };
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}
pub fn primary(displays: &[Monitor]) -> Option<&Monitor> {
    displays.iter().find(|m| m.primary).or(displays.first())
}
/// The display that contains most of the rectangle, or `None` when the user cannot reach it.
pub fn locate(r: Rect, displays: &[Monitor]) -> Option<&Monitor> {
    // Invisible resize borders extend a few pixels into the next display.
    const REACHABLE: i32 = 48;
    displays
        .iter()
        .filter(|m| {
            let (w, h) = r.shared(m.full);
            w > 0 && w >= r.w.min(REACHABLE) && h >= r.h.min(REACHABLE)
        })
        .max_by_key(|m| r.overlap(m.full))
}
pub fn zoomed(id: usize) -> bool {
    unsafe { IsZoomed(id as _) != 0 }
}
pub fn minimized(id: usize) -> bool {
    unsafe { IsIconic(id as _) != 0 }
}
/// Outer window rectangle and visible frame.
pub fn bounds(id: usize) -> (Rect, Rect) {
    unsafe {
        let mut r = zeroed();
        GetWindowRect(id as _, &mut r);
        let mut frame = r;
        DwmGetWindowAttribute(
            id as _,
            DWMWA_EXTENDED_FRAME_BOUNDS as _,
            (&raw mut frame).cast(),
            size_of::<RECT>() as _,
        );
        (rect(r), rect(frame))
    }
}
fn placement(id: usize) -> Option<WINDOWPLACEMENT> {
    unsafe {
        let mut p: WINDOWPLACEMENT = zeroed();
        p.length = size_of::<WINDOWPLACEMENT>() as _;
        (GetWindowPlacement(id as _, &mut p) != 0).then_some(p)
    }
}
/// Where the window is, or where it will return when it is minimized.
pub fn position(id: usize) -> Rect {
    if minimized(id)
        && let Some(p) = placement(id)
    {
        return rect(p.rcNormalPosition);
    }
    bounds(id).1
}
fn send(id: usize, r: Rect) {
    unsafe {
        SetWindowPos(
            id as _,
            null_mut(),
            r.x,
            r.y,
            r.w,
            r.h,
            SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
        );
    }
}
/// Queues a move on the window's own thread, so a stalled client cannot block the caller.
pub fn place(id: usize, target: Rect) {
    let (r, b) = bounds(id);
    if b == target || !visible(id) || minimized(id) || zoomed(id) {
        return;
    }
    send(
        id,
        Rect {
            x: target.x + r.x - b.x,
            y: target.y + r.y - b.y,
            w: target.w + r.w - b.w,
            h: target.h + r.h - b.h,
        },
    )
}
/// Moves a window into `area` and keeps it minimized or maximized. Shows such a window if hidden.
pub fn reach(id: usize, area: Rect) {
    let (zoomed, minimized) = (zoomed(id), minimized(id));
    if !zoomed && !minimized {
        return send(id, bounds(id).0.clamp(area));
    }
    let Some(mut p) = placement(id) else { return };
    let r = rect(p.rcNormalPosition).clamp(area);
    p.rcNormalPosition = RECT {
        left: r.x,
        top: r.y,
        right: r.x + r.w,
        bottom: r.y + r.h,
    };
    p.flags |= WPF_ASYNCWINDOWPLACEMENT;
    p.showCmd = if minimized {
        SW_SHOWMINNOACTIVE
    } else {
        SW_SHOWNOACTIVATE
    } as _;
    unsafe {
        SetWindowPlacement(id as _, &p);
        if zoomed && !minimized {
            // An already maximized window ignores a new normal position, so restore it first.
            ShowWindowAsync(id as _, SW_SHOWMAXIMIZED);
        }
    }
}
const PROBE_MS: u32 = 20;
fn ask(id: usize, msg: u32, data: isize) -> bool {
    let mut result = 0;
    unsafe {
        SendMessageTimeoutW(
            id as _,
            msg,
            0,
            data,
            SMTO_ABORTIFHUNG | SMTO_BLOCK,
            PROBE_MS,
            &mut result,
        ) != 0
    }
}
pub fn responsive(id: usize) -> bool {
    ask(id, WM_NULL, 0)
}
/// Minimum tracking size, or `None` when the client does not answer in time.
pub fn minimum(id: usize) -> Option<(i32, i32)> {
    let mut info: MINMAXINFO = unsafe { zeroed() };
    ask(id, WM_GETMINMAXINFO, (&raw mut info) as _)
        .then_some((info.ptMinTrackSize.x, info.ptMinTrackSize.y))
}

#[cfg(test)]
fn display(name: &str, x: i32, primary: bool) -> Monitor {
    let full = Rect {
        x,
        y: 0,
        w: 1000,
        h: 800,
    };
    Monitor {
        name: name.into(),
        id: name.into(),
        work: full,
        full,
        primary,
    }
}
#[test]
fn locate_uses_the_largest_overlap_and_reports_lost_windows() {
    let displays = [display("a", -1000, false), display("b", 0, true)];
    let window = |x| Rect {
        x,
        y: 100,
        w: 400,
        h: 300,
    };
    assert_eq!(locate(window(-300), &displays).unwrap().name, "a");
    assert_eq!(locate(window(-100), &displays).unwrap().name, "b");
    assert_eq!(locate(window(1000), &displays), None);
    assert_eq!(locate(window(993), &displays), None);
    assert_eq!(primary(&displays).unwrap().name, "b");
    assert_eq!(primary(&displays[..1]).unwrap().name, "a");
    let area = displays[1].work;
    assert_eq!(window(5000).clamp(area), window(600));
    assert_eq!(
        Rect {
            w: 9000,
            h: 9000,
            ..window(-5000)
        }
        .clamp(area),
        area
    );
}
