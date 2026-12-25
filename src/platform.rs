use std::{
    mem::zeroed,
    ptr::{null, null_mut},
    sync::{Arc, Mutex},
};
use vdesk_wm::{border::Ring, config::*, ipc::wide, layout::Rect, screen::*, visibility::*};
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
/// Corner radius in DIP.
fn corner(id: usize) -> i32 {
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
    match preference {
        DWMWCP_DONOTROUND => 0,
        DWMWCP_ROUNDSMALL => 4,
        _ => 8,
    }
}

/// Size, corner radius and color, which decide every pixel of a strip.
type Contents = (i32, i32, i32, u32);
/// Layered window for one part of the border, with a bitmap that is reused between frames.
struct Strip {
    hwnd: HWND,
    dc: HDC,
    bitmap: HBITMAP,
    pixels: *mut u32,
    capacity: (usize, usize),
    drawn: Option<Contents>,
}
impl Strip {
    fn new(class: *const u16, instance: HINSTANCE) -> Self {
        unsafe {
            Self {
                hwnd: CreateWindowExW(
                    WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_NOACTIVATE
                        | WS_EX_TOOLWINDOW
                        | WS_EX_TOPMOST,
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
                    null(),
                ),
                dc: CreateCompatibleDC(null_mut()),
                bitmap: null_mut(),
                pixels: null_mut(),
                capacity: (0, 0),
                drawn: None,
            }
        }
    }
    fn reserve(&mut self, w: usize, h: usize) -> bool {
        if w <= self.capacity.0 && h <= self.capacity.1 {
            return true;
        }
        // Spare room avoids a new bitmap on each frame of a growing window.
        let w = w.max(self.capacity.0).next_multiple_of(64);
        let h = h.max(self.capacity.1).next_multiple_of(64);
        unsafe {
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as _,
                biWidth: w as _,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..zeroed()
            };
            let mut pixels = null_mut();
            let bitmap =
                CreateDIBSection(self.dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
            if bitmap.is_null() {
                return false;
            }
            SelectObject(self.dc, bitmap);
            DeleteObject(self.bitmap);
            self.bitmap = bitmap;
            self.pixels = pixels.cast();
            self.capacity = (w, h);
        }
        true
    }
    /// Draws into the bitmap. The screen stays the same until `upload`.
    fn paint(&mut self, ring: &Ring, r: Rect, color: u32) -> bool {
        if self.drawn == Some((r.w, r.h, ring.radius(), color)) {
            return true;
        }
        self.drawn = None;
        if !self.reserve(r.w as _, r.h as _) {
            return false;
        }
        let (stride, rows) = self.capacity;
        unsafe {
            GdiFlush();
            let pixels = std::slice::from_raw_parts_mut(self.pixels, stride * rows);
            ring.paint(r, color, stride, pixels);
        }
        true
    }
    fn upload(&mut self, ring: &Ring, r: Rect, color: u32) -> bool {
        let contents = Some((r.w, r.h, ring.radius(), color));
        if self.drawn == contents {
            return true;
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as _,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as _,
        };
        let done = unsafe {
            UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &POINT { x: r.x, y: r.y },
                &SIZE { cx: r.w, cy: r.h },
                self.dc,
                &POINT { x: 0, y: 0 },
                0,
                &blend,
                ULW_ALPHA,
            ) != 0
        };
        if done {
            self.drawn = contents;
        }
        done
    }
}
impl Drop for Strip {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
            DeleteDC(self.dc);
            DeleteObject(self.bitmap);
        }
    }
}

pub struct BorderWindow([Strip; 4]);
impl BorderWindow {
    pub fn new() -> Self {
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = w!("vdesk-wm.border");
            let wc = WNDCLASSW {
                hInstance: instance,
                lpszClassName: class,
                lpfnWndProc: Some(DefWindowProcW),
                ..zeroed()
            };
            RegisterClassW(&wc);
            Self(std::array::from_fn(|_| Strip::new(class, instance)))
        }
    }
    pub fn draw(&mut self, id: usize, c: &Border) {
        if id == 0 || !c.enabled || !self.show(id, c) {
            for strip in &self.0 {
                unsafe { ShowWindow(strip.hwnd, SW_HIDE) };
            }
        }
    }
    fn show(&mut self, id: usize, c: &Border) -> bool {
        let frame = bounds(id).1;
        if frame.w <= 0 || frame.h <= 0 {
            return false;
        }
        let dpi = unsafe { GetDpiForWindow(id as _) } as i32;
        let ring = Ring::new(frame, c.width, corner(id), dpi);
        let color = u32::from_str_radix(&c.active_color[1..], 16).unwrap();
        let parts = ring.strips();
        // Painting first keeps the time between the four window updates short.
        for step in [Strip::paint, Strip::upload] {
            for (strip, r) in self.0.iter_mut().zip(parts) {
                if r.h > 0 && !step(strip, &ring, r, color) {
                    return false;
                }
            }
        }
        unsafe {
            let mut batch = BeginDeferWindowPos(4);
            // A fixed order among the strips lets Windows skip a border that did not change.
            let mut above = HWND_TOPMOST;
            for (strip, r) in self.0.iter().zip(parts) {
                if batch.is_null() {
                    return false;
                }
                let show = if r.h > 0 {
                    SWP_SHOWWINDOW
                } else {
                    SWP_HIDEWINDOW
                };
                batch = DeferWindowPos(
                    batch,
                    strip.hwnd,
                    above,
                    r.x,
                    r.y,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE | show,
                );
                above = strip.hwnd;
            }
            !batch.is_null() && EndDeferWindowPos(batch) != 0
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
