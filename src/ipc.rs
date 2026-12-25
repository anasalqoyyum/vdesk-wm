use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    os::windows::io::FromRawHandle,
    ptr::{null, null_mut},
    sync::mpsc,
};
use windows_sys::{
    Win32::{
        Foundation::*,
        Security::{Authorization::*, *},
        Storage::FileSystem::*,
        System::{Pipes::*, Threading::*},
        UI::WindowsAndMessaging::*,
    },
    core::w,
};
pub type Reply = Result<Value, String>;
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub command: String,
    #[serde(default)]
    pub monitor: Option<usize>,
}
pub struct Call {
    pub request: Request,
    pub reply: mpsc::SyncSender<Reply>,
}
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}
fn logon() -> io::Result<String> {
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut stats = [0usize; 32];
        let mut n = 0;
        let ok = GetTokenInformation(
            token,
            TokenLogonSid,
            (&raw mut stats).cast(),
            size_of_val(&stats) as _,
            &mut n,
        );
        CloseHandle(token);
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let groups = &*stats.as_ptr().cast::<TOKEN_GROUPS>();
        let sid = groups.Groups[0].Sid;
        Ok(format!(
            "{}-{}",
            *GetSidSubAuthority(sid, 1),
            *GetSidSubAuthority(sid, 2)
        ))
    }
}
pub fn pipe() -> io::Result<String> {
    Ok(format!(r"\\.\pipe\vdesk-wm-{}", logon()?))
}
pub struct Lock(HANDLE);
impl Drop for Lock {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}
pub fn lock() -> io::Result<Lock> {
    unsafe {
        let h = CreateMutexW(null(), 0, w!("Local\\vdesk-wm"));
        if h.is_null() {
            return Err(io::Error::last_os_error());
        }
        let exists = GetLastError() == ERROR_ALREADY_EXISTS;
        let lock = Lock(h);
        if exists {
            return Err(io::Error::other("vdesk-wm already running in this session"));
        }
        Ok(lock)
    }
}
fn server(first: bool) -> io::Result<File> {
    unsafe {
        let name = wide(&pipe()?);
        let acl = wide(&format!("D:P(A;;GA;;;S-1-5-5-{})", logon()?));
        let mut sd = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as _,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let h = CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX
                | if first {
                    FILE_FLAG_FIRST_PIPE_INSTANCE
                } else {
                    0
                },
            PIPE_REJECT_REMOTE_CLIENTS,
            32,
            65536,
            4096,
            500,
            &sa,
        );
        let err = io::Error::last_os_error();
        LocalFree(sd);
        if h == INVALID_HANDLE_VALUE {
            return Err(err);
        }
        Ok(File::from_raw_handle(h))
    }
}
pub const WAKE: u32 = WM_APP + 1;
pub fn listen(hwnd: usize) -> io::Result<mpsc::Receiver<Call>> {
    use std::os::windows::io::AsRawHandle;
    let (tx, rx) = mpsc::channel();
    let mut file = server(true)?;
    std::thread::spawn(move || {
        loop {
            if unsafe { ConnectNamedPipe(file.as_raw_handle(), null_mut()) } == 0
                && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED
            {
                file = while_retry_server();
                continue;
            }
            let next = server(false);
            let calls = tx.clone();
            std::thread::spawn(move || {
                let mut line = String::new();
                if BufReader::new((&file).take(4097))
                    .read_line(&mut line)
                    .is_err()
                    || line.len() > 4096
                {
                    return;
                }
                let (reply, events) = mpsc::sync_channel(8);
                match serde_json::from_str(&line) {
                    Ok(request) => {
                        if calls.send(Call { request, reply }).is_err() {
                            return;
                        }
                        unsafe {
                            PostMessageW(hwnd as _, WAKE, 0, 0);
                        }
                    }
                    Err(e) => {
                        let _ = writeln!(
                            file,
                            "{}",
                            serde_json::to_string(&Reply::Err(e.to_string())).unwrap()
                        );
                        return;
                    }
                }
                for event in events {
                    if writeln!(file, "{}", serde_json::to_string(&event).unwrap()).is_err() {
                        break;
                    }
                }
            });
            file = match next {
                Ok(f) => f,
                Err(_) => while_retry_server(),
            };
        }
    });
    Ok(rx)
}
fn while_retry_server() -> File {
    loop {
        std::thread::sleep(std::time::Duration::from_millis(200));
        if let Ok(f) = server(false) {
            return f;
        }
    }
}
pub fn init() -> io::Result<()> {
    use crate::config::*;
    std::fs::create_dir_all(path().parent().unwrap())?;
    let file = File::create_new(path())?;
    serde_json::to_writer_pretty(file, &Config::default())?;
    Ok(())
}
pub fn valid(s: &str) -> bool {
    let a: Vec<_> = s.split_whitespace().collect();
    let number = |n: &str| n.parse::<usize>().is_ok_and(|v| (1..=64).contains(&v));
    match a.as_slice() {
        ["workspace" | "movetoworkspace", n] if number(n) => true,
        ["workspace", "create"] | ["game-mode", "on" | "off" | "toggle" | "status"] => true,
        ["workspace", "remove", n] => number(n),
        [
            "movefocus" | "movewindow" | "swapwindow" | "focusmonitor" | "movetomonitor",
            "left" | "right" | "up" | "down",
        ] => true,
        [
            "resizewindow",
            "left" | "right" | "up" | "down" | "width" | "height",
            n,
        ] => n
            .parse::<i32>()
            .is_ok_and(|x| x != 0 && (-8192..=8192).contains(&x)),
        [
            "status" | "doctor" | "monitors" | "clients" | "workspaces" | "subscribe" | "pause"
            | "resume" | "reload" | "quit" | "focusnext" | "focusprev" | "togglefloating"
            | "togglesplit" | "fullscreen" | "closewindow",
        ] => true,
        _ => false,
    }
}
#[test]
fn commands() {
    assert!(valid("workspace 1"));
    assert!(!valid("workspace 0"));
    assert!(!valid("workspace 65"));
    assert!(!valid("resizewindow down abc"));
    assert!(valid("resizewindow width 50") && valid("resizewindow height -50"));
    assert!(!valid("resizewindow width") && !valid("resizewindow width 0"));
    assert!(valid("closewindow") && !valid("closewindow 5"));
}
