use std::{
    mem::zeroed,
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
};
use vdesk_wm::{config::*, ipc::wide, layout::Rect, screen::*, visibility::*};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::{Dwm::*, Gdi::*},
        System::{LibraryLoader::GetModuleHandleW, Registry::*, Threading::*},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
    core::w,
};

pub fn cursor(displays: &[Monitor]) -> Option<&Monitor> {
    let mut pt = POINT { x: 0, y: 0 };
    unsafe { GetCursorPos(&mut pt) };
    let r = Rect {
        x: pt.x,
        y: pt.y,
        w: 1,
        h: 1,
    };
    locate(r, displays).or(primary(displays))
}
pub fn foreground() -> usize {
    unsafe { GetForegroundWindow() as _ }
}
/// Returns false when Windows denies the activation.
pub fn focus(id: usize) -> bool {
    unsafe { SetForegroundWindow(id as _) != 0 }
}
/// Asks a window to close. The application can show a prompt or refuse.
pub fn close(id: usize) -> Result<(), String> {
    unsafe {
        if IsWindowEnabled(id as _) == 0 {
            return Err("the window waits for a dialog".into());
        }
        if PostMessageW(id as _, WM_CLOSE, 0, 0) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}
/// Starts a program without a shell and records a failure once the attempt ends.
pub fn launch(program: String, args: Vec<String>, failure: Arc<Mutex<Option<String>>>) {
    std::thread::spawn(move || {
        let mut command = std::process::Command::new(&program);
        command.args(args);
        if let Some(home) = std::env::var_os("USERPROFILE") {
            command.current_dir(home);
        }
        match command.spawn() {
            Ok(child) => unsafe {
                AllowSetForegroundWindow(child.id());
            },
            Err(e) => *failure.lock().unwrap() = Some(format!("cannot launch {program}: {e}")),
        }
    });
}
pub fn fullscreen(id: usize, m: &Monitor) -> bool {
    !zoomed(id) && bounds(id).1 == m.full
}
pub fn process(id: usize) -> Option<(u32, String)> {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(id as _, &mut pid);
        if pid == std::process::id() || pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut s = [0u16; 2048];
        let mut n = s.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, s.as_mut_ptr(), &mut n);
        let mut token = null_mut();
        let mut elevated = 1u32;
        let mut size = 0;
        if OpenProcessToken(h, windows_sys::Win32::Security::TOKEN_QUERY, &mut token) != 0 {
            windows_sys::Win32::Security::GetTokenInformation(
                token,
                windows_sys::Win32::Security::TokenElevation,
                (&raw mut elevated).cast(),
                4,
                &mut size,
            );
            CloseHandle(token);
        }
        CloseHandle(h);
        (ok != 0 && elevated == 0).then(|| (pid, string(&s)))
    }
}
pub fn game(c: &Config, path: &str) -> bool {
    c.game_mode.executables.iter().any(|s| {
        s.eq_ignore_ascii_case(path) || s.eq_ignore_ascii_case(path.rsplit('\\').next().unwrap())
    })
}
/// Returns how to manage a window. A `known` client keeps its place while it hangs or has no title.
pub fn inspect(id: usize, c: &Config, known: bool) -> Option<(u32, Action)> {
    unsafe {
        let h = id as HWND;
        if !visible(id)
            || cloaked(id) != Some(0)
            || !known && IsHungAppWindow(h) != 0
            || h == GetShellWindow()
            || !GetWindow(h, GW_OWNER).is_null()
        {
            return None;
        }
        let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
        let style = GetWindowLongW(h, GWL_STYLE) as u32;
        if ex & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT) != 0
            || style & WS_CHILD != 0
        {
            return None;
        }
        let mut buf = [0; 512];
        GetClassNameW(h, buf.as_mut_ptr(), 512);
        let class = string(&buf);
        if matches!(
            class.as_str(),
            "Progman"
                | "WorkerW"
                | "Shell_TrayWnd"
                | "Shell_SecondaryTrayWnd"
                | "#32770"
                | "Windows.UI.Core.CoreWindow"
                | "XamlExplorerHostIslandWindow"
                | "tooltips_class32"
                | "MultitaskingViewFrame"
                | "Ghost"
        ) {
            return None;
        }
        buf.fill(0);
        if GetWindowTextW(h, buf.as_mut_ptr(), 512) == 0 && !known {
            return None;
        }
        let (pid, path) = process(id)?;
        let exe = path
            .rsplit('\\')
            .next()
            .unwrap_or(&path)
            .to_ascii_lowercase();
        if matches!(
            exe.as_str(),
            "shellexperiencehost.exe"
                | "startmenuexperiencehost.exe"
                | "searchhost.exe"
                | "textinputhost.exe"
                | "lockapp.exe"
                | "widgets.exe"
        ) || game(c, &path)
        {
            return None;
        }
        let action = c.rule(&path, &class, &string(&buf));
        if action == Action::Ignore {
            return None;
        }
        Some((
            pid,
            if style & WS_THICKFRAME == 0 {
                Action::Float
            } else {
                action
            },
        ))
    }
}
pub fn startup(on: bool) -> Result<(), String> {
    unsafe {
        let mut key = null_mut();
        let result = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Run"),
            0,
            KEY_SET_VALUE,
            &mut key,
        );
        if result != 0 {
            return Err(format!("Run key error {result}"));
        }
        let name = w!("vdesk-wm");
        let result = if on {
            let value = wide(&format!(
                "\"{}\"",
                std::env::current_exe()
                    .map_err(|e| e.to_string())?
                    .display()
            ));
            RegSetValueExW(
                key,
                name,
                0,
                REG_SZ,
                value.as_ptr().cast(),
                (value.len() * 2) as _,
            )
        } else {
            RegDeleteValueW(key, name)
        };
        RegCloseKey(key);
        if result == 0 || (!on && result == ERROR_FILE_NOT_FOUND) {
            Ok(())
        } else {
            Err(format!("startup error {result}"))
        }
    }
}
pub const TRAY: u32 = WM_APP + 2;
pub fn tray(h: HWND, on: bool) -> bool {
    unsafe {
        let mut data: NOTIFYICONDATAW = zeroed();
        data.cbSize = size_of::<NOTIFYICONDATAW>() as _;
        data.hWnd = h;
        data.uID = 1;
        data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        data.uCallbackMessage = TRAY;
        data.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        data.szTip[..9].copy_from_slice(&wide("vdesk-wm"));
        Shell_NotifyIconW(if on { NIM_ADD } else { NIM_DELETE }, &data) != 0
    }
}
pub fn menu(h: HWND, p: &Pause) -> usize {
    unsafe {
        let menu = CreatePopupMenu();
        for (i, label) in [
            if p.paused { "Resume" } else { "Pause" },
            "Game Mode",
            "Reload configuration",
            "Open configuration",
            "Quit",
        ]
        .iter()
        .enumerate()
        {
            AppendMenuW(
                menu,
                if i == 1 && p.manual { MF_CHECKED } else { 0 },
                i + 1,
                wide(label).as_ptr(),
            );
        }
        let mut pt = zeroed();
        GetCursorPos(&mut pt);
        SetForegroundWindow(h);
        let id = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            h,
            null(),
        );
        DestroyMenu(menu);
        id as _
    }
}
unsafe extern "system" fn paint_border(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        if msg == WM_PAINT {
            let mut ps = zeroed();
            let dc = BeginPaint(h, &mut ps);
            let brush = CreateSolidBrush(GetWindowLongPtrW(h, GWLP_USERDATA) as u32);
            FillRect(dc, &ps.rcPaint, brush);
            DeleteObject(brush);
            EndPaint(h, &ps);
            return 0;
        }
        DefWindowProcW(h, msg, w, l)
    }
}
fn corner_radius(id: usize, dpi: i32) -> i32 {
    if zoomed(id) {
        return 0;
    }
    let mut preference = DWMWCP_DEFAULT;
    unsafe {
        DwmGetWindowAttribute(
            id as _,
            DWMWA_WINDOW_CORNER_PREFERENCE as _,
            (&raw mut preference).cast(),
            size_of_val(&preference) as _,
        );
    }
    // DWM exposes the preference, but not the rendered radius.
    let dip = match preference {
        DWMWCP_DONOTROUND => 0,
        DWMWCP_ROUNDSMALL => 4,
        _ => 8,
    };
    (dip * dpi + 48) / 96
}

fn frame_region(r: Rect, radius: i32) -> HRGN {
    unsafe {
        if radius == 0 {
            CreateRectRgn(r.x, r.y, r.x + r.w, r.y + r.h)
        } else {
            // CreateRoundRectRgn excludes the bottom and right boundary pixels.
            CreateRoundRectRgn(
                r.x,
                r.y,
                r.x + r.w + 1,
                r.y + r.h + 1,
                radius * 2,
                radius * 2,
            )
        }
    }
}

pub struct BorderWindow(HWND);
impl BorderWindow {
    pub fn new() -> Self {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = w!("vdesk-wm.border");
            let wc = WNDCLASSW {
                hInstance: instance,
                lpszClassName: class,
                lpfnWndProc: Some(paint_border),
                ..zeroed()
            };
            RegisterClassW(&wc);
            Self(CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                class,
                null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null_mut(),
            ))
        }
    }
    pub fn draw(&self, id: usize, c: &Border) {
        unsafe {
            if self.0.is_null() {
                return;
            }
            if id == 0 || !c.enabled {
                ShowWindow(self.0, SW_HIDE);
                return;
            }
            let r = bounds(id).1;
            let dpi = GetDpiForWindow(id as _) as i32;
            let g = ((c.width * dpi + 48) / 96).max(1);
            let radius = corner_radius(id, dpi);
            let color = u32::from_str_radix(&c.active_color[1..], 16).unwrap();
            SetWindowLongPtrW(self.0, GWLP_USERDATA, (color.swap_bytes() >> 8) as isize);
            let inside = Rect {
                x: g,
                y: g,
                w: r.w,
                h: r.h,
            };
            let region = frame_region(inside.inset(-g), if radius == 0 { 0 } else { radius + g });
            let hole = frame_region(inside, radius);
            if CombineRgn(region, region, hole, RGN_DIFF) == 0 {
                DeleteObject(hole);
                DeleteObject(region);
                ShowWindow(self.0, SW_HIDE);
                return;
            }
            DeleteObject(hole);
            if SetWindowRgn(self.0, region, 0) == 0 {
                DeleteObject(region);
                ShowWindow(self.0, SW_HIDE);
                return;
            }
            SetLayeredWindowAttributes(self.0, 0, 255, LWA_ALPHA);
            SetWindowPos(
                self.0,
                HWND_TOPMOST,
                r.x - g,
                r.y - g,
                r.w + g * 2,
                r.h + g * 2,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            InvalidateRect(self.0, null(), 0);
            UpdateWindow(self.0);
        }
    }
}
impl Drop for BorderWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

#[test]
fn a_failed_launch_is_reported() {
    let failure = Arc::new(Mutex::new(None));
    let program = "vdesk-wm missing \u{540d}.exe";
    launch(program.into(), vec!["a b".into()], failure.clone());
    let start = std::time::Instant::now();
    while failure.lock().unwrap().is_none() {
        assert!(start.elapsed().as_secs() < 10);
        std::thread::yield_now()
    }
    let text = failure.lock().unwrap().take().unwrap();
    assert!(text.contains(program), "{text}");
}
