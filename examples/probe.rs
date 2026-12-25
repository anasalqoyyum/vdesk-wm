use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Command, Stdio},
    ptr::null_mut,
    time::{Duration, Instant},
};
use vdesk_wm::visibility::*;
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        UI::{HiDpi::*, WindowsAndMessaging::*},
    },
    core::w,
};
use winvd::*;

fn restore(id: usize) -> bool {
    request_show(id) && reveal(vec![id], Duration::from_millis(60)).is_empty()
}
struct Fixture(Child, usize);
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn fixture(x: i32, y: i32) -> Fixture {
    let mut c = Command::new(std::env::current_exe().unwrap())
        .args(["child", &x.to_string(), &y.to_string()])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(c.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    Fixture(c, line.trim().parse().unwrap())
}
fn wait(f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(3));
        std::thread::yield_now()
    }
}
fn native(id: usize) -> Result<()> {
    let h = windows::Win32::Foundation::HWND(id as _);
    let original = get_current_desktop()?.get_id()?;
    let before = get_desktops()?.len();
    assert_eq!(get_desktop_by_window(h)?.get_id()?, original);
    let (tx, rx) = std::sync::mpsc::channel::<DesktopEvent>();
    let _listener = listen_desktop_events(tx)?;
    std::thread::sleep(Duration::from_millis(250));
    let desk = create_desktop()?;
    let result = std::panic::catch_unwind(|| -> Result<()> {
        let target = desk.get_id()?;
        move_window_to_desktop(target, &h)?;
        wait(|| get_desktop_by_window(h).and_then(|d| d.get_id()).ok() == Some(target));
        let t = Instant::now();
        switch_desktop(target)?;
        wait(|| get_current_desktop().and_then(|d| d.get_id()).ok() == Some(target));
        println!("switch GUID observed in {:?}", t.elapsed());
        std::thread::sleep(Duration::from_millis(450));
        move_window_to_desktop(original, &h)?;
        Ok(())
    });
    let back = switch_desktop(original);
    std::thread::sleep(Duration::from_millis(500));
    remove_desktop(desk, get_desktop(original))?;
    back?;
    std::thread::sleep(Duration::from_millis(300));
    let events: Vec<_> = rx.try_iter().collect();
    println!("events {}", events.len());
    assert!(
        events
            .iter()
            .any(|e| matches!(e, DesktopEvent::DesktopCreated(_)))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, DesktopEvent::DesktopChanged { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e, DesktopEvent::DesktopDestroyed { .. }))
    );
    assert!(
        events
            .iter()
            .any(|e| matches!(e,DesktopEvent::WindowChanged(window) if *window==h))
    );
    assert_eq!(get_desktops()?.len(), before);
    assert_eq!(get_current_desktop()?.get_id()?, original);
    result.unwrap()
}
fn main() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let args: Vec<_> = std::env::args().collect();
        match args.get(1).map(String::as_str) {
            Some("child") => {
                let h = CreateWindowExW(
                    WS_EX_APPWINDOW,
                    w!("STATIC"),
                    w!("vdesk-wm probe"),
                    WS_OVERLAPPEDWINDOW,
                    args[2].parse().unwrap(),
                    args[3].parse().unwrap(),
                    320,
                    220,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                );
                assert!(!h.is_null());
                if let Some(corner) = args.get(4) {
                    let corner: i32 = corner.parse().unwrap();
                    DwmSetWindowAttribute(
                        h,
                        DWMWA_WINDOW_CORNER_PREFERENCE as _,
                        (&raw const corner).cast(),
                        4,
                    );
                }
                ShowWindow(h, SW_SHOWNA);
                println!("{}", h as usize);
                std::io::stdout().flush().unwrap();
                let mut msg = std::mem::zeroed();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&msg);
                }
                return;
            }
            Some("hide") => {
                let id = args[2].parse().unwrap();
                assert!(hide(id));
                wait(|| !visible(id));
                std::process::abort()
            }
            _ => {}
        }
        unsafe extern "system" fn collect(_: HMONITOR, _: HDC, r: *mut RECT, p: isize) -> i32 {
            unsafe { (*(p as *mut Vec<RECT>)).push(*r) };
            1
        }
        let mut monitors: Vec<RECT> = vec![];
        EnumDisplayMonitors(
            null_mut(),
            std::ptr::null(),
            Some(collect),
            (&raw mut monitors) as _,
        );
        let fixtures: Vec<_> = monitors
            .iter()
            .map(|r| fixture(r.left + 30, r.top + 60))
            .collect();
        std::thread::sleep(Duration::from_millis(500));
        if args.get(1).is_some_and(|a| a == "native") {
            native(fixtures[0].1).unwrap();
            return;
        }
        for f in &fixtures {
            let id = f.1;
            let h = id as HWND;
            let cloak = |value: i32| {
                DwmSetWindowAttribute(h, DWMWA_CLOAK as u32, (&raw const value).cast(), 4)
            };
            let hr = cloak(1);
            println!("cloak {hr:x} {:?}", cloaked(id));
            if hr >= 0 {
                assert!(cloak(0) >= 0)
            }
            ShowWindowAsync(h, SW_HIDE);
            wait(|| !visible(id));
            assert!(!hide(id) && !restore(id) && !visible(id));
            ShowWindowAsync(h, SW_SHOWNA);
            wait(|| visible(id));
            let mut times = vec![];
            for _ in 0..50 {
                let t = Instant::now();
                assert!(hide(id));
                wait(|| !visible(id));
                assert!(restore(id));
                times.push(t.elapsed());
                assert!(fixtures.iter().all(|other| visible(other.1)));
            }
            times.sort();
            println!("hide + restore p50 {:?} p95 {:?}", times[25], times[47]);
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["hide", &id.to_string()])
                .status()
                .unwrap();
            assert!(!status.success() && !visible(id) && owned(id));
            assert!(restore(id));
            assert!(!owned(id));
            println!("crash restored");
            for cmd in [SW_SHOWMINNOACTIVE, SW_SHOWMAXIMIZED] {
                ShowWindowAsync(h, cmd);
                wait(|| {
                    if cmd == SW_SHOWMAXIMIZED {
                        IsZoomed(h) != 0
                    } else {
                        IsIconic(h) != 0
                    }
                });
                assert!(hide(id));
                wait(|| !visible(id));
                assert!(restore(id));
                println!(
                    "cmd {cmd} minimized {} maximized {}",
                    IsIconic(h),
                    IsZoomed(h)
                );
                assert!(if cmd == SW_SHOWMAXIMIZED {
                    IsZoomed(h) != 0
                } else {
                    IsIconic(h) != 0
                });
            }
        }
    }
}
