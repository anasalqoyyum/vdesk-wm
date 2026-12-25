use std::{
    cell::RefCell,
    mem::zeroed,
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicU8, AtomicU64, Ordering::Relaxed},
        mpsc,
    },
    thread::JoinHandle,
};
use vdesk_wm::gesture::*;
use windows_sys::Win32::{
    Foundation::*,
    System::{LibraryLoader::GetModuleHandleW, Threading::*},
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// Posted to the host window when `Pointer::signals` has news.
pub const GESTURE: u32 = WM_APP + 8;
const CONFIGURE: u32 = WM_APP + 1;
const CANCEL: u32 = WM_APP + 2;
const CLICK: u32 = WM_APP + 3;
/// Marks a click that the daemon returns to the application.
const RETURNED: usize = 0x7664_6573;

/// Modifiers and buttons, while gestures are available.
pub type Settings = Option<(u32, Buttons)>;
static SETTINGS: Mutex<Settings> = Mutex::new(None);
static WINDOWS: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static POINT: AtomicU64 = AtomicU64::new(0);
static STATUS: AtomicU8 = AtomicU8::new(0);

struct Hook {
    machine: Machine,
    mods: u32,
    handle: HHOOK,
    host: usize,
    signals: mpsc::Sender<Signal>,
}
thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}
fn held(key: u16) -> bool {
    unsafe { GetAsyncKeyState(key.into()) < 0 }
}
pub fn escape() -> bool {
    held(VK_ESCAPE)
}
fn pressed_modifiers() -> u32 {
    [
        (MOD_ALT, held(VK_MENU)),
        (MOD_CONTROL, held(VK_CONTROL)),
        (MOD_SHIFT, held(VK_SHIFT)),
        (MOD_WIN, held(VK_LWIN) || held(VK_RWIN)),
    ]
    .iter()
    .filter(|m| m.1)
    .fold(0, |all, m| all | m.0)
}
fn target(mods: u32, at: POINT) -> Option<usize> {
    if pressed_modifiers() != mods {
        return None;
    }
    let id = unsafe { GetAncestor(WindowFromPoint(at), GA_ROOT) } as usize;
    WINDOWS.lock().unwrap().contains(&id).then_some(id)
}
unsafe extern "system" fn mouse(code: i32, w: usize, l: isize) -> isize {
    let input = match w as u32 {
        WM_MOUSEMOVE => Some(Input::Move),
        WM_LBUTTONDOWN => Some(Input::Down(Button::Left)),
        WM_LBUTTONUP => Some(Input::Up(Button::Left)),
        WM_RBUTTONDOWN => Some(Input::Down(Button::Right)),
        WM_RBUTTONUP => Some(Input::Up(Button::Right)),
        WM_MBUTTONDOWN => Some(Input::Down(Button::Middle)),
        WM_MBUTTONUP => Some(Input::Up(Button::Middle)),
        _ => None,
    };
    if code == HC_ACTION as i32
        && let info = unsafe { &*(l as *const MSLLHOOKSTRUCT) }
        && info.dwExtraInfo != RETURNED
        && let Some(input) = input
        && HOOK.with_borrow_mut(|h| h.as_mut().is_some_and(|h| h.input(input, info.pt)))
    {
        return 1;
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}
impl Hook {
    fn input(&mut self, input: Input, pt: POINT) -> bool {
        let mods = self.mods;
        let (swallow, signal) = self
            .machine
            .handle(input, (pt.x, pt.y), || target(mods, pt));
        if self.machine.dragging() {
            POINT.store(
                u64::from(pt.x as u32) << 32 | u64::from(pt.y as u32),
                Relaxed,
            )
        }
        unsafe {
            match signal {
                Some(Signal::Click(b)) => {
                    PostThreadMessageW(GetCurrentThreadId(), CLICK, b as usize, 0);
                }
                Some(signal) => {
                    let _ = self.signals.send(signal);
                    PostMessageW(self.host as _, GESTURE, 0, 0);
                }
                None => {}
            }
            if input != Input::Move && self.mods == 0 && self.machine.idle() {
                PostThreadMessageW(GetCurrentThreadId(), CONFIGURE, 0, 0);
            }
        }
        swallow
    }
    /// Keeps the hook while gestures are available or a withheld release is still due.
    fn configure(&mut self) {
        let settings = *SETTINGS.lock().unwrap();
        let threshold = unsafe { GetSystemMetrics(SM_CXDRAG) };
        self.machine.configure(settings.map(|s| s.1), threshold);
        self.mods = settings.map_or(0, |s| s.0);
        let wanted = settings.is_some() || !self.machine.idle();
        unsafe {
            if wanted && self.handle.is_null() {
                self.handle =
                    SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), GetModuleHandleW(null()), 0);
            } else if !wanted && !self.handle.is_null() {
                UnhookWindowsHookEx(self.handle);
                self.handle = null_mut()
            }
        }
        STATUS.store(
            match (wanted, self.handle.is_null()) {
                (true, true) => 2,
                (true, false) => 1,
                _ => 0,
            },
            Relaxed,
        )
    }
}
fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs.len() as _, inputs.as_ptr(), size_of::<INPUT>() as _);
    }
}
fn click(button: usize) {
    // Injected buttons are physical, and the hook reports them after Windows swaps them.
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) != 0 };
    let left = (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP);
    let right = (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP);
    let (down, up) = if button == Button::Middle as usize {
        (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP)
    } else if (button == Button::Left as usize) != swapped {
        left
    } else {
        right
    };
    send(&[down, up].map(|flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                dwExtraInfo: RETURNED,
                ..unsafe { zeroed() }
            },
        },
    }))
}
/// Sends an unassigned key. Without it, releasing Alt or Win after a withheld click opens a menu.
pub fn mask() {
    send(&[0, KEYEVENTF_KEYUP].map(|flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0xe8,
                dwFlags: flags,
                ..unsafe { zeroed() }
            },
        },
    }))
}
/// Runs the mouse hook on its own thread, so a busy manager cannot delay the pointer.
pub struct Pointer {
    thread: u32,
    handle: Option<JoinHandle<()>>,
    pub signals: mpsc::Receiver<Signal>,
}
impl Pointer {
    pub fn new(host: HWND) -> Self {
        let host = host as usize;
        let (tx, signals) = mpsc::channel();
        let (ready, id) = mpsc::channel();
        let handle = std::thread::spawn(move || unsafe {
            let mut msg: MSG = zeroed();
            PeekMessageW(&mut msg, null_mut(), 0, 0, PM_NOREMOVE);
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
            HOOK.set(Some(Hook {
                machine: Machine::default(),
                mods: 0,
                handle: null_mut(),
                host,
                signals: tx,
            }));
            ready.send(GetCurrentThreadId()).unwrap();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                match msg.message {
                    CONFIGURE => HOOK.with_borrow_mut(|h| h.as_mut().unwrap().configure()),
                    CANCEL => HOOK.with_borrow_mut(|h| h.as_mut().unwrap().machine.cancel()),
                    CLICK => click(msg.wParam),
                    _ => {}
                }
            }
            if let Some(h) = HOOK.take()
                && !h.handle.is_null()
            {
                UnhookWindowsHookEx(h.handle);
            }
        });
        Self {
            thread: id.recv().unwrap(),
            handle: Some(handle),
            signals,
        }
    }
    fn post(&self, msg: u32) {
        unsafe {
            PostThreadMessageW(self.thread, msg, 0, 0);
        }
    }
    pub fn configure(&self, settings: Settings) {
        *SETTINGS.lock().unwrap() = settings;
        self.post(CONFIGURE)
    }
    pub fn cancel(&self) {
        self.post(CANCEL)
    }
    /// Windows that a gesture can act on.
    pub fn publish(&self, ids: Vec<usize>) {
        *WINDOWS.lock().unwrap() = ids
    }
    /// The latest pointer position of the current drag.
    pub fn point(&self) -> Point {
        let p = POINT.load(Relaxed);
        ((p >> 32) as u32 as i32, p as u32 as i32)
    }
    pub fn status(&self) -> &'static str {
        ["off", "active", "failed"][STATUS.load(Relaxed) as usize]
    }
}
impl Drop for Pointer {
    fn drop(&mut self) {
        self.post(WM_QUIT);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}
