use std::io::{BufRead, BufReader, Write};
use vdesk_wm::{config, ipc::*, visibility};
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "dispatch") {
        args.remove(0);
    }
    let mut monitor = None;
    if let Some(i) = args.iter().position(|s| s == "--monitor") {
        if i + 1 >= args.len() {
            return Err("missing monitor number".into());
        }
        monitor = Some(args.remove(i + 1).parse()?);
        args.remove(i);
    }
    let command = args.join(" ");
    match command.as_str() {
        "init-config" => {
            init()?;
            println!("{}", config::path().display());
            return Ok(());
        }
        "recover" => {
            let _guard = lock()?;
            let hidden = visibility::recover(std::time::Duration::from_secs(2));
            if !hidden.is_empty() {
                return Err(visibility::summary(&hidden).into());
            }
            println!("{{\"recovered\":true}}");
            return Ok(());
        }
        _ if !valid(&command) => return Err("unknown command or invalid arguments".into()),
        _ => {}
    }
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe()?).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                std::io::Error::new(e.kind(), "Cannot connect to vdesk-wm. Start vdesk-wm.exe first. If it exited, check %USERPROFILE%\\.config\\vdesk-wm\\startup-error.log.")
            } else { e }
        })?;
    if matches!(
        command.split_whitespace().next(),
        Some(
            "movefocus"
                | "focusnext"
                | "focusprev"
                | "focusmonitor"
                | "workspace"
                | "movetoworkspace"
        )
    ) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{
            System::Pipes::GetNamedPipeServerProcessId,
            UI::WindowsAndMessaging::AllowSetForegroundWindow,
        };
        unsafe {
            let mut pid = 0;
            if GetNamedPipeServerProcessId(f.as_raw_handle(), &mut pid) != 0 {
                AllowSetForegroundWindow(pid);
            }
        }
    }
    let subscribe = command == "subscribe";
    writeln!(
        f,
        "{}",
        serde_json::to_string(&Request { command, monitor })?
    )?;
    for line in BufReader::new(f).lines() {
        let value: Reply = serde_json::from_str(&line?)?;
        println!("{}", value?);
        if !subscribe {
            return Ok(());
        }
    }
    Err("daemon disconnected".into())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1)
    }
}
