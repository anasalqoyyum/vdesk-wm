use crate::{
    ipc::wide,
    layout::{Rect, closest, nearest},
    visibility::visible,
};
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
/// The next display in a direction. Displays that touch the current one come first, then the one
/// closest to the window.
fn adjacent<'a>(
    from: &Monitor,
    window: Rect,
    d: &str,
    displays: &'a [Monitor],
) -> Option<&'a Monitor> {
    let (a, b) = (from.full, window);
    displays
        .iter()
        .filter(|m| {
            let m = m.full;
            match d {
                "left" => m.x + m.w <= a.x,
                "right" => m.x >= a.x + a.w,
                "up" => m.y + m.h <= a.y,
                _ => m.y >= a.y + a.h,
            }
        })
        .min_by_key(|m| {
            let (aligned, along, across) = a.gaps(m.full, d);
            (
                !aligned,
                along + across,
                b.gaps(m.full, d).2,
                b.rank(m.full, d),
            )
        })
}
/// The window that directional focus selects. `windows` lists the eligible windows of the active
/// workspace on a display.
pub fn directional(
    from: Rect,
    d: &str,
    monitor: &Monitor,
    displays: &[Monitor],
    cross: bool,
    windows: impl Fn(&Monitor) -> Vec<(usize, Rect)>,
) -> Option<usize> {
    nearest(from, d, windows(monitor)).or_else(|| {
        let next = adjacent(monitor, from, d, displays).filter(|_| cross)?;
        closest(from, d, windows(next))
    })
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
fn send(id: usize, r: Rect, flags: u32) {
    unsafe {
        SetWindowPos(
            id as _,
            null_mut(),
            r.x,
            r.y,
            r.w,
            r.h,
            SWP_ASYNCWINDOWPOS | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER | flags,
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
        0,
    )
}
/// Queues a move without a size, so the application can adapt to another DPI on the way.
pub fn slide(id: usize, x: i32, y: i32) {
    let (r, b) = bounds(id);
    let r = Rect {
        x: x + r.x - b.x,
        y: y + r.y - b.y,
        ..r
    };
    send(id, r, SWP_NOSIZE)
}
/// Moves a window into `area` and keeps it minimized or maximized. Shows such a window if hidden.
pub fn reach(id: usize, area: Rect) {
    let (zoomed, minimized) = (zoomed(id), minimized(id));
    if !zoomed && !minimized {
        return send(id, bounds(id).0.clamp(area), 0);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    fn monitor(name: &str, full: Rect) -> Monitor {
        Monitor {
            name: name.into(),
            id: name.into(),
            work: Rect {
                h: full.h - 48,
                ..full
            },
            full,
            primary: name == "main",
        }
    }
    type Windows<'a> = &'a [(&'a str, usize, Rect)];
    /// Focuses in a direction from a window. An absent window starts from its empty display.
    fn go(
        displays: &[Monitor],
        windows: Windows,
        on: &str,
        id: usize,
        d: &str,
        cross: bool,
    ) -> Option<usize> {
        let m = displays.iter().find(|m| m.name == on).unwrap();
        let from = windows.iter().find(|w| w.1 == id).map_or(m.work, |w| w.2);
        directional(from, d, m, displays, cross, |m| {
            let own = windows.iter().filter(|w| w.0 == m.name);
            own.map(|w| (w.1, w.2)).collect()
        })
    }

    #[test]
    fn focus_crosses_to_an_offset_portrait_display() {
        // The test machine: a portrait display left of the primary one, with another scale.
        let displays = [
            monitor("main", r(0, 0, 2560, 1440)),
            monitor("side", r(-1080, -300, 1080, 1920)),
        ];
        let windows = [
            ("main", 1, r(6, 6, 1271, 1380)),
            ("main", 2, r(1283, 6, 1271, 1380)),
            ("side", 3, r(-1074, -294, 1068, 927)),
            ("side", 4, r(-1074, 639, 1068, 927)),
        ];
        let go = |on, id, d, cross| go(&displays, &windows, on, id, d, cross);
        // Repeated Alt+H reaches the other window first, then the left display.
        assert_eq!(go("main", 2, "left", true), Some(1));
        assert_eq!(go("main", 1, "left", true), Some(4));
        assert_eq!(go("main", 1, "left", false), None);
        assert_eq!(go("side", 3, "right", true), Some(1));
        assert_eq!(go("side", 4, "right", true), Some(1));
        assert_eq!(go("side", 4, "right", false), None);
        // The side display is not above or below, although its center is.
        for d in ["up", "down", "right"] {
            assert_eq!(go("main", 2, d, true), None, "{d}")
        }
        assert_eq!(go("side", 3, "down", true), Some(4));
        assert_eq!(go("side", 4, "down", true), None);
    }
    #[test]
    fn focus_leaves_a_full_row_instead_of_dropping_to_the_next_row() {
        let displays = [
            monitor("main", r(0, 0, 1000, 1048)),
            monitor("left", r(-1000, 0, 1000, 1048)),
        ];
        let windows = [
            ("main", 1, r(0, 0, 1000, 300)),
            ("main", 2, r(0, 300, 500, 700)),
            ("main", 3, r(500, 300, 500, 700)),
            ("left", 4, r(-1000, 0, 1000, 1000)),
        ];
        assert_eq!(go(&displays, &windows, "main", 1, "left", true), Some(4));
        assert_eq!(go(&displays, &windows, "main", 3, "left", true), Some(2));
        assert_eq!(go(&displays, &windows, "main", 2, "left", true), Some(4));
    }
    #[test]
    fn focus_crosses_vertical_displays() {
        let displays = [
            monitor("main", r(0, 0, 1920, 1080)),
            monitor("top", r(-320, -2160, 3840, 2160)),
            monitor("bottom", r(400, 1080, 1280, 720)),
        ];
        let windows = [
            ("main", 1, r(0, 0, 960, 1032)),
            ("main", 2, r(960, 0, 960, 1032)),
            ("top", 3, r(-320, -2160, 1280, 2112)),
            ("top", 4, r(960, -2160, 2560, 1000)),
            ("top", 5, r(960, -1160, 2560, 1112)),
            ("bottom", 6, r(400, 1080, 1280, 672)),
        ];
        let go = |on, id, d| go(&displays, &windows, on, id, d, true);
        assert_eq!(go("main", 1, "up"), Some(3));
        assert_eq!(go("main", 2, "up"), Some(5));
        assert_eq!(go("main", 1, "down"), Some(6));
        assert_eq!(go("bottom", 6, "up"), Some(2));
        assert_eq!(go("top", 5, "down"), Some(2));
        assert_eq!(go("top", 5, "up"), Some(4));
        assert_eq!(go("main", 1, "left"), None);
    }
    #[test]
    fn focus_stops_at_an_empty_display() {
        let displays = [
            monitor("main", r(0, 0, 1000, 800)),
            monitor("middle", r(-1000, 0, 1000, 800)),
            monitor("far", r(-2000, 0, 1000, 800)),
        ];
        let windows = [
            ("main", 1, r(0, 0, 1000, 752)),
            ("far", 2, r(-2000, 0, 1000, 752)),
        ];
        let go = |on, id, d, cross| go(&displays, &windows, on, id, d, cross);
        assert_eq!(go("main", 1, "left", true), None);
        // An empty workspace can hand the focus to either neighbor.
        assert_eq!(go("middle", 0, "right", true), Some(1));
        assert_eq!(go("middle", 0, "left", true), Some(2));
        assert_eq!(go("middle", 0, "left", false), None);
        assert_eq!(go("middle", 0, "up", true), None);
    }
    #[test]
    fn stacked_neighbors_follow_the_window_position() {
        let displays = [
            monitor("main", r(0, 0, 1200, 2000)),
            monitor("upper", r(-1000, -100, 1000, 1000)),
            monitor("lower", r(-1600, 900, 1600, 900)),
            monitor("corner", r(1200, -900, 1600, 900)),
        ];
        let windows = [
            ("main", 1, r(0, 0, 1200, 700)),
            ("main", 2, r(0, 1200, 1200, 700)),
            ("upper", 3, r(-1000, -100, 1000, 952)),
            ("lower", 4, r(-1600, 900, 1600, 852)),
            ("corner", 5, r(1200, -900, 1600, 852)),
        ];
        let go = |on, id, d| go(&displays, &windows, on, id, d, true);
        assert_eq!(go("main", 1, "left"), Some(3));
        assert_eq!(go("main", 2, "left"), Some(4));
        assert_eq!(go("upper", 3, "down"), Some(4));
        // A display that only touches the corner is the last choice.
        assert_eq!(go("main", 1, "right"), Some(5));
        assert_eq!(go("main", 1, "up"), Some(5));
        assert_eq!(go("corner", 5, "left"), Some(3));
    }
}
