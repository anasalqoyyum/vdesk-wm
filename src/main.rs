#![windows_subsystem = "windows"]
mod manager;
mod platform;
mod pointer;
use manager::{Change, FOLLOW, Manager, RESPONDED, RESTORE, SETTLE};
use platform::*;
use pointer::GESTURE;
use std::{
    mem::zeroed,
    ptr::{null, null_mut},
    sync::{
        Mutex,
        atomic::{AtomicIsize, Ordering},
        mpsc,
    },
};
use vdesk_wm::{config::*, ipc::*, layout::Rect, screen::bounds, visibility};
use windows_sys::{
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{LibraryLoader::*, Threading::*},
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
    core::w,
};

static WINDOW: AtomicIsize = AtomicIsize::new(0);
const UPDATE: u32 = WM_APP + 3;
const DESKTOP: u32 = WM_APP + 4;
const CONFIG: u32 = WM_APP + 5;
const GEOMETRY: u32 = WM_APP + 6;
const DRAG_START: u32 = WM_APP + 9;
const DRAG_END: u32 = WM_APP + 10;
const RELEASE: u32 = WM_APP + 11;
const DROP: usize = 8;
/// The window in the last native move or resize, with its bounds at the start.
static DRAG: Mutex<Option<(usize, Rect)>> = Mutex::new(None);
fn post(msg: u32) {
    unsafe {
        PostMessageW(WINDOW.load(Ordering::Relaxed) as _, msg, 0, 0);
    }
}
unsafe extern "system" fn event(
    _: HWINEVENTHOOK,
    e: u32,
    h: HWND,
    object: i32,
    child: i32,
    _: u32,
    _: u32,
) {
    if e == EVENT_SYSTEM_DESKTOPSWITCH {
        // The lock screen and UAC receive the button release instead of this desktop.
        post(RELEASE);
        return;
    }
    if h.is_null() || object != 0 || child != 0 {
        return;
    }
    if e == EVENT_OBJECT_LOCATIONCHANGE {
        if foreground() == h as usize {
            post(GEOMETRY)
        }
    } else if e == EVENT_SYSTEM_MOVESIZESTART {
        *DRAG.lock().unwrap() = Some((h as _, bounds(h as _).1));
        post(DRAG_START)
    } else if e == EVENT_SYSTEM_MOVESIZEEND {
        post(DRAG_END)
    } else {
        post(UPDATE)
    }
}
unsafe extern "system" fn procedure(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        match msg {
            WM_DISPLAYCHANGE | WM_SETTINGCHANGE => post(DESKTOP),
            WM_ENDSESSION if w == 0 => return 0,
            WM_CLOSE | WM_ENDSESSION => {
                PostQuitMessage(0);
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(h, msg, w, l)
    }
}
fn watch_config() {
    std::thread::spawn(|| unsafe {
        let folder = wide(&path().parent().unwrap().to_string_lossy());
        let h = FindFirstChangeNotificationW(
            folder.as_ptr(),
            0,
            FILE_NOTIFY_CHANGE_LAST_WRITE | FILE_NOTIFY_CHANGE_FILE_NAME,
        );
        if h == INVALID_HANDLE_VALUE {
            return;
        }
        while WaitForSingleObject(h, INFINITE) == WAIT_OBJECT_0 {
            post(CONFIG);
            if FindNextChangeNotification(h) == 0 {
                break;
            }
        }
        FindCloseChangeNotification(h);
    });
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    unsafe {
        let _lock = lock()?;
        // Windows that do not respond keep their marker. The manager retries and lists them in status.
        visibility::recover(std::time::Duration::from_millis(500));
        if !path().exists() {
            init()?
        }
        let config = Config::read()?;
        let instance = GetModuleHandleW(null());
        let class = w!("vdesk-wm.host");
        let wc = WNDCLASSW {
            hInstance: instance,
            lpszClassName: class,
            lpfnWndProc: Some(procedure),
            ..zeroed()
        };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW,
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
        );
        if h.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        WINDOW.store(h as _, Ordering::Relaxed);
        let calls = listen(h as _)?;
        let mut manager = Manager::new(h, config)?;
        let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
        let mut hooks = vec![];
        for (a, b) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
            (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
            (EVENT_SYSTEM_DESKTOPSWITCH, EVENT_SYSTEM_DESKTOPSWITCH),
            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_HIDE),
            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
            (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
        ] {
            let hook = SetWinEventHook(
                a,
                b,
                null_mut(),
                Some(event),
                0,
                0,
                WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
            );
            if hook.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            hooks.push(hook)
        }
        let _listener = if manager.config.workspaces.mode == Mode::Native {
            let (tx, rx) = mpsc::channel::<winvd::DesktopEvent>();
            let listener =
                winvd::listen_desktop_events(tx).map_err(|e| format!("desktop listener: {e:?}"))?;
            std::thread::spawn(move || {
                for _ in rx {
                    post(DESKTOP)
                }
            });
            Some(listener)
        } else {
            None
        };
        watch_config();
        manager.refresh(Change::Instant);
        let mut msg: MSG = zeroed();
        let mut pending = false;
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            match msg.message {
                WAKE => {
                    for call in calls.try_iter() {
                        let result = manager.command(&call.request.command, call.request.monitor);
                        let _ = call.reply.try_send(result);
                        if call.request.command == "subscribe" {
                            manager.listeners.push(call.reply)
                        }
                    }
                }
                WM_HOTKEY => manager.shortcut(msg.wParam as _),
                CONFIG => {
                    SetTimer(h, 3, 150, None);
                }
                UPDATE => {
                    if !pending {
                        pending = true;
                        SetTimer(h, 2, 25, None);
                    }
                }
                DESKTOP => {
                    manager.refresh(Change::Instant);
                    SetTimer(h, 4, 350, None);
                }
                GEOMETRY => {
                    if manager.geometry() {
                        post(UPDATE)
                    }
                }
                GESTURE => manager.gesture_signals(),
                RELEASE => manager.cancel_gesture(),
                DRAG_START => {
                    let drag = DRAG.lock().unwrap().take();
                    if let Some((id, start)) = drag {
                        manager.drag_start(id, start)
                    }
                }
                DRAG_END => {
                    // Windows can still apply the last size, or restore it after Escape.
                    SetTimer(h, DROP, 25, None);
                }
                RESPONDED => manager.responded(msg.wParam),
                WM_TIMER => {
                    if !matches!(msg.wParam, 1 | FOLLOW) {
                        KillTimer(h, msg.wParam);
                    }
                    match msg.wParam {
                        1 => manager.tick(),
                        2 => {
                            pending = false;
                            manager.refresh(Change::Event)
                        }
                        3 => {
                            let _ = manager.reload(false);
                        }
                        4 | RESTORE => manager.refresh(Change::Instant),
                        SETTLE => manager.settle(),
                        FOLLOW => manager.follow(),
                        DROP => manager.drag_end(),
                        _ => {}
                    }
                }
                TRAY if msg.lParam as u32 == WM_RBUTTONUP => {
                    let cmd = match menu(h, &manager.pause) {
                        1 if manager.pause.paused => "resume",
                        1 => "pause",
                        2 => "game-mode toggle",
                        3 => "reload",
                        4 => {
                            let _ = std::process::Command::new("notepad.exe")
                                .arg(path())
                                .spawn();
                            ""
                        }
                        5 => "quit",
                        _ => "",
                    };
                    if !cmd.is_empty() {
                        let _ = manager.command(cmd, None);
                    }
                }
                x if x == taskbar => {
                    if manager.config.show_tray_icon {
                        tray(h, true);
                    }
                    post(DESKTOP)
                }
                _ => {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if manager.quitting {
                break;
            }
        }
        for hook in hooks {
            UnhookWinEvent(hook);
        }
        drop(manager);
        // The pipe thread still has to deliver the reply to a quit command.
        std::thread::sleep(std::time::Duration::from_millis(30));
        DestroyWindow(h);
        Ok(())
    }
}
fn main() {
    if let Err(e) = run() {
        let _ = std::fs::write(path().with_file_name("startup-error.log"), e.to_string());
        std::process::exit(1)
    }
}
