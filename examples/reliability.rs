//! Drives a debug build of the daemon with disposable windows and simulated displays.
//! Run `cargo build --bins --examples`, then `target\debug\examples\reliability.exe [scenario]`.
use serde_json::{Value, json};
use std::{
    cell::Cell,
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, AtomicI32, AtomicU32, Ordering::Relaxed},
    time::{Duration, Instant},
};
use vdesk_wm::{ipc, keys, layout::Rect, screen::*, visibility::*};
use windows_sys::{
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        System::{JobObjects::*, LibraryLoader::GetModuleHandleW, Threading::GetCurrentProcess},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
    core::w,
};

static MIN_W: AtomicI32 = AtomicI32::new(0);
static MIN_H: AtomicI32 = AtomicI32::new(0);
static STALL_MOVE: AtomicU32 = AtomicU32::new(0);
static STALL_RESTORE: AtomicU32 = AtomicU32::new(0);
static REFUSE: AtomicBool = AtomicBool::new(false);
static KEEP_OPEN: AtomicBool = AtomicBool::new(false);
static MOVES: AtomicU32 = AtomicU32::new(0);
const STALL: u32 = WM_APP + 1;
const SHOW: u32 = WM_APP + 2;
const CLOAK: u32 = WM_APP + 3;

unsafe extern "system" fn window(h: HWND, msg: u32, w: usize, l: isize) -> isize {
    unsafe {
        match msg {
            WM_GETMINMAXINFO => {
                let info = &mut *(l as *mut MINMAXINFO);
                info.ptMinTrackSize.x = MIN_W.load(Relaxed);
                info.ptMinTrackSize.y = MIN_H.load(Relaxed);
                return 0;
            }
            WM_WINDOWPOSCHANGING => {
                let p = &mut *(l as *mut WINDOWPOS);
                if p.flags & (SWP_NOSIZE | SWP_NOMOVE) == 0 {
                    MOVES.fetch_add(1, Relaxed);
                    std::thread::sleep(Duration::from_millis(STALL_MOVE.swap(0, Relaxed).into()));
                    if IsZoomed(h) == 0 {
                        std::thread::sleep(Duration::from_millis(
                            STALL_RESTORE.swap(0, Relaxed).into(),
                        ));
                    }
                    if REFUSE.load(Relaxed) {
                        p.cx = 333;
                        p.cy = 222
                    }
                }
            }
            STALL => std::thread::sleep(Duration::from_millis(w as _)),
            SHOW => {
                ShowWindow(h, w as _);
            }
            CLOAK => {
                let value = w as i32;
                DwmSetWindowAttribute(h, DWMWA_CLOAK as _, (&raw const value).cast(), 4);
            }
            // Lets the test activate the next fixture.
            WM_ACTIVATE if w != 0 => {
                AllowSetForegroundWindow(ASFW_ANY);
            }
            // A canceled save prompt.
            WM_CLOSE if KEEP_OPEN.load(Relaxed) => return 0,
            WM_DESTROY => PostQuitMessage(0),
            _ => {}
        }
        DefWindowProcW(h, msg, w, l)
    }
}
fn child(args: &[String]) {
    unsafe {
        let class = w!("vdesk-wm.fixture");
        let wc = WNDCLASSW {
            hInstance: GetModuleHandleW(null()),
            lpszClassName: class,
            lpfnWndProc: Some(window),
            hbrBackground: 6 as _,
            ..std::mem::zeroed()
        };
        RegisterClassW(&wc);
        let style = if args[2] == "fixed" {
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU
        } else {
            WS_OVERLAPPEDWINDOW
        };
        let h = CreateWindowExW(
            WS_EX_APPWINDOW,
            class,
            ipc::wide(&args[2]).as_ptr(),
            style,
            args[0].parse().unwrap(),
            args[1].parse().unwrap(),
            400,
            300,
            null_mut(),
            null_mut(),
            wc.hInstance,
            null(),
        );
        assert!(!h.is_null());
        ShowWindow(h, SW_SHOWNA);
        println!("{}", h as usize);
        let id = h as usize;
        std::thread::spawn(move || {
            let h = id as HWND;
            for line in std::io::stdin().lines() {
                let line = line.unwrap();
                let (cmd, rest) = line.split_once(' ').unwrap_or((&line, ""));
                let n = rest.parse::<u32>().unwrap_or(0);
                match cmd {
                    "stall" => drop(PostMessageW(h, STALL, n as _, 0)),
                    "show" => drop(PostMessageW(h, SHOW, n as _, 0)),
                    "cloak" => drop(PostMessageW(h, CLOAK, n as _, 0)),
                    "stall-move" => STALL_MOVE.store(n, Relaxed),
                    "stall-restore" => STALL_RESTORE.store(n, Relaxed),
                    "refuse" => REFUSE.store(n != 0, Relaxed),
                    "keep-open" => KEEP_OPEN.store(n != 0, Relaxed),
                    "min" => {
                        MIN_W.store(n as _, Relaxed);
                        MIN_H.store(n as _, Relaxed)
                    }
                    "title" => drop(SetWindowTextW(h, ipc::wide(rest).as_ptr())),
                    "close" => drop(PostMessageW(h, WM_CLOSE, 0, 0)),
                    "moves" => println!("{}", MOVES.load(Relaxed)),
                    _ => panic!("{line}"),
                }
            }
            std::process::exit(0)
        });
        let mut msg = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    }
}
struct Fixture {
    process: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    id: usize,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}
impl Fixture {
    fn new(x: i32, y: i32, title: &str) -> Self {
        let mut process = Command::new(std::env::current_exe().unwrap())
            .args(["child", &x.to_string(), &y.to_string(), title])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut output = BufReader::new(process.stdout.take().unwrap());
        let mut line = String::new();
        output.read_line(&mut line).unwrap();
        Self {
            input: process.stdin.take().unwrap(),
            process,
            output,
            id: line.trim().parse().unwrap(),
        }
    }
    fn send(&self, s: &str) {
        writeln!(&self.input, "{s}").unwrap()
    }
    fn moves(&mut self) -> u32 {
        self.send("moves");
        let mut line = String::new();
        self.output.read_line(&mut line).unwrap();
        line.trim().parse().unwrap()
    }
    fn show(&self, cmd: i32) {
        self.send(&format!("show {cmd}"))
    }
    fn activate(&self) {
        wait("fixture activation", || {
            unsafe { SetForegroundWindow(self.id as _) };
            pause(20);
            focused() == self.id
        })
    }
}
fn focused() -> usize {
    unsafe { GetForegroundWindow() as _ }
}
fn wait(reason: &str, f: impl Fn() -> bool) {
    let t = Instant::now();
    while !f() {
        assert!(t.elapsed() < Duration::from_secs(8), "timeout: {reason}");
        std::thread::sleep(Duration::from_millis(5))
    }
}
fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms))
}
fn call(command: &str, monitor: Option<usize>) -> Result<Value, String> {
    let io = |e: std::io::Error| format!("disconnected: {e}");
    let mut f = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(ipc::pipe().unwrap())
        .map_err(io)?;
    writeln!(f, "{}", json!({"command": command, "monitor": monitor})).map_err(io)?;
    let mut line = String::new();
    BufReader::new(f).read_line(&mut line).map_err(io)?;
    serde_json::from_str::<ipc::Reply>(&line).map_err(|e| format!("disconnected: {e}"))?
}
/// Runs a command and returns how long the reply took.
fn timed(command: &str, monitor: Option<usize>) -> f64 {
    let t = Instant::now();
    call(command, monitor).unwrap_or_else(|e| panic!("{command}: {e}"));
    t.elapsed().as_secs_f64() * 1000.
}
/// Enlarges the focused tile on whichever edge has a neighbor.
fn grow(pixels: i32) {
    let grown = ["right", "left", "down", "up"]
        .iter()
        .any(|edge| call(&format!("resizewindow {edge} {pixels}"), None).is_ok());
    assert!(grown, "no split to resize")
}
struct Lab {
    folder: PathBuf,
    daemon: Cell<Option<Child>>,
}
impl Drop for Lab {
    fn drop(&mut self) {
        if let Some(mut d) = self.daemon.take() {
            let _ = d.kill();
            let _ = d.wait();
        }
    }
}
impl Lab {
    fn new() -> Self {
        let folder = std::env::current_exe()
            .unwrap()
            .with_file_name(format!("reliability-{}", std::process::id()));
        std::fs::create_dir_all(folder.join(".config/vdesk-wm")).unwrap();
        let lab = Self {
            folder,
            daemon: Cell::new(None),
        };
        lab.configure(json!({}));
        lab.displays(&["a", "b"]);
        lab
    }
    fn configure(&self, workspaces: Value) {
        let exe = "reliability.exe";
        let config = json!({
            "workspaces": workspaces,
            "workspaceShortcuts": false,
            "keybindings": {
                "Alt+Shift+F22": "game-mode toggle",
                "Alt+Shift+F23": "workspace 2",
                "Alt+Shift+F24": "workspace 1",
            },
            "windowRules": [
                {"exe": exe, "title": "float", "action": "float"},
                {"exe": exe, "title": "ignore", "action": "ignore"},
                {"exe": exe, "action": "tile"},
                {"action": "ignore"},
            ],
        });
        std::fs::write(
            self.folder.join(".config/vdesk-wm/config.json"),
            config.to_string(),
        )
        .unwrap()
    }
    /// Splits the primary work area into side by side displays, in the given order. Names follow
    /// the order, as Windows assigns them. IDs stay with the display.
    fn displays(&self, order: &[&str]) {
        let work = real();
        let list: Vec<_> = order
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let r = Rect {
                    x: work.x + i as i32 * (work.w / 2),
                    w: work.w / 2,
                    ..work
                };
                Monitor {
                    name: format!("SIM{}", i + 1),
                    id: id.to_string(),
                    work: r,
                    full: Rect { h: r.h + 8, ..r },
                    primary: i == 0,
                }
            })
            .collect();
        let file = self.folder.join("displays.json");
        let next = self.folder.join("displays.new");
        std::fs::write(&next, serde_json::to_string(&list).unwrap()).unwrap();
        std::fs::rename(next, file).unwrap();
    }
    fn change_displays(&self, order: &[&str]) {
        self.displays(order);
        unsafe { PostMessageW(host(), WM_DISPLAYCHANGE, 0, 0) };
        call("status", None).unwrap();
        pause(450)
    }
    fn command(&self, exe: &str) -> Command {
        let bin = std::env::current_exe().unwrap();
        let mut c = Command::new(bin.parent().unwrap().with_file_name(exe));
        c.env("USERPROFILE", &self.folder)
            .env("VDESK_WM_TEST_MONITORS", self.folder.join("displays.json"));
        c
    }
    fn start(&self, abort: u32) {
        let d = self
            .command("vdesk-wm.exe")
            .env("VDESK_WM_TEST_ABORT", abort.to_string())
            .spawn()
            .unwrap();
        self.daemon.set(Some(d));
        let t = Instant::now();
        while call("status", None).is_err() {
            assert!(t.elapsed() < Duration::from_secs(5), "daemon startup");
            pause(20)
        }
        pause(250)
    }
    fn kill(&self) {
        let mut d = self.daemon.take().unwrap();
        d.kill().unwrap();
        d.wait().unwrap();
    }
    fn died(&self) {
        let mut d = self.daemon.take().unwrap();
        assert_eq!(
            d.wait().unwrap().code(),
            Some(99),
            "expected the test abort"
        )
    }
    fn quit(&self) -> Result<Value, String> {
        let reply = call("quit", None);
        let mut d = self.daemon.take().unwrap();
        let t = Instant::now();
        while d.try_wait().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(3), "shutdown timeout");
            pause(5)
        }
        reply
    }
    fn recover(&self) -> Result<String, String> {
        let out = self.command("vdesk-wmctl.exe").arg("recover").output();
        let out = out.unwrap();
        if out.status.success() {
            Ok(String::from_utf8_lossy(&out.stdout).into())
        } else {
            Err(String::from_utf8_lossy(&out.stderr).into())
        }
    }
}
fn host() -> HWND {
    unsafe { FindWindowW(w!("vdesk-wm.host"), null()) }
}
/// The part of the actual primary work area that holds the simulated displays.
fn real() -> Rect {
    let work = primary(&monitors()).unwrap().work;
    // Keep each half wider than it is tall, so the first split is horizontal.
    Rect {
        h: work.h.min(work.w * 3 / 8),
        ..work
    }
}
fn half(i: i32) -> Rect {
    let r = real();
    Rect {
        x: r.x + i * (r.w / 2),
        w: r.w / 2,
        ..r
    }
}
fn client(f: &Fixture) -> Option<Value> {
    let all = call("clients", None).unwrap();
    all.as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == f.id)
        .cloned()
}
fn place_of(f: &Fixture) -> (String, String) {
    let c = client(f).expect("managed client");
    let text = |k: &str| c[k].as_str().unwrap().to_string();
    (text("monitor"), text("workspace"))
}
fn on(monitor: &str, workspace: usize) -> (String, String) {
    (monitor.into(), workspace.to_string())
}
fn frame(f: &Fixture) -> Rect {
    bounds(f.id).1
}
fn inside(f: &Fixture, area: Rect) -> bool {
    let r = position(f.id);
    r.overlap(area) == i64::from(r.w) * i64::from(r.h) && r.w > 0
}
fn occupancy(monitor: usize, number: usize) -> u64 {
    let all = call("workspaces", None).unwrap();
    let found = all
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["monitor"] == monitor && w["number"] == number)
        .unwrap()["windows"]
        .as_u64();
    found.unwrap()
}
fn active(monitor: usize) -> u64 {
    let all = call("workspaces", None).unwrap();
    let found = all
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["monitor"] == monitor && w["active"] == true)
        .unwrap()["number"]
        .as_u64();
    found.unwrap()
}

/// Issue 2: ends the daemon at every step of a hide and reveal, then recovers.
fn crash(lab: &Lab) {
    let normal = Fixture::new(50, 50, "normal");
    let second = Fixture::new(80, 80, "second");
    let small = Fixture::new(110, 110, "minimized");
    let large = Fixture::new(140, 140, "float");
    let gone = Fixture::new(170, 170, "app hidden");
    let cloak = Fixture::new(200, 200, "app cloaked");
    gone.show(SW_HIDE);
    small.show(SW_SHOWMINNOACTIVE);
    cloak.send("cloak 1");
    wait("setup", || {
        !visible(gone.id) && minimized(small.id) && cloaked(cloak.id) != Some(0)
    });
    // The normal position of the maximized window must survive.
    let floating = frame(&large);
    large.show(SW_SHOWMAXIMIZED);
    let mut points = 0;
    for n in 1.. {
        lab.start(n);
        let mut alive = true;
        // The second and third switch reverse the previous one without waiting for it.
        for space in ["workspace 2", "workspace 1", "workspace 2", "workspace 1"] {
            if call(space, Some(1)).is_err() {
                alive = false;
                break;
            }
        }
        if alive {
            // Every step ran. Graceful shutdown must leave the same state.
            println!("crash: steps end at {n}");
            lab.kill();
            lab.start(0);
            call("workspace 2", Some(1)).unwrap();
            wait("hide before quit", || !visible(normal.id));
            lab.quit().unwrap();
        } else {
            points += 1;
            lab.died();
            if n % 2 == 0 {
                lab.recover().unwrap();
                lab.recover().unwrap();
            } else {
                lab.start(0);
                assert_eq!(
                    call("status", None).unwrap()["unresolved"],
                    json!([]),
                    "{n}"
                );
                lab.quit().unwrap();
            }
        }
        for f in [&normal, &second, &small, &large] {
            wait(&format!("window visible after step {n}"), || visible(f.id));
            assert!(!owned(f.id), "marker left after step {n}")
        }
        assert!(
            minimized(small.id) && zoomed(large.id),
            "state at step {n}: minimized {} maximized {}",
            minimized(small.id),
            zoomed(large.id)
        );
        assert!(
            !visible(gone.id) && !owned(gone.id),
            "revealed app window at step {n}"
        );
        assert!(
            cloaked(cloak.id) != Some(0) && !owned(cloak.id),
            "cloaked at {n}"
        );
        if !alive {
            continue;
        }
        break;
    }
    large.show(SW_SHOWNOACTIVATE);
    wait("restored size", || frame(&large) == floating);
    println!("crash: recovered after {points} abort points");

    // The application shows or destroys windows that the manager has hidden.
    lab.start(0);
    call("workspace 2", Some(1)).unwrap();
    wait("hide", || !visible(normal.id));
    normal.show(SW_SHOWNA);
    pause(300);
    wait("app reveal is hidden again", || !visible(normal.id));
    assert!(owned(normal.id));
    drop(second);
    pause(100);
    lab.kill();
    lab.recover().unwrap();
    assert!(visible(normal.id));
    // An application hide after recovery stays hidden.
    normal.show(SW_HIDE);
    wait("app hide", || !visible(normal.id));
    lab.recover().unwrap();
    pause(100);
    assert!(!visible(normal.id));
    normal.show(SW_SHOWNA);
    wait("app show", || visible(normal.id));

    // A window that cannot answer keeps its marker and is reported.
    lab.start(0);
    call("workspace 2", Some(1)).unwrap();
    wait("hide", || !visible(normal.id));
    normal.send("stall 7000");
    pause(50);
    let error = lab.quit().unwrap_err();
    assert!(error.contains("\"normal\""), "{error}");
    assert!(
        lab.folder.join(".config/vdesk-wm/recovery.log").exists(),
        "recovery log"
    );
    assert!(owned(normal.id));
    let error = lab.recover().unwrap_err();
    assert!(error.contains("1 still hidden"), "{error}");
    lab.start(0);
    let status = call("status", None).unwrap();
    assert_eq!(
        status["unresolved"][0]["title"], "normal",
        "startup must continue and report: {status}"
    );
    wait("late reveal", || visible(normal.id));
    wait("marker released", || !owned(normal.id));
    wait("managed again", || client(&normal).is_some());
    assert_eq!(call("status", None).unwrap()["unresolved"], json!([]));
    lab.quit().unwrap();
    println!("unresolved: reported by quit, recover and status, then restored");
}
/// Issue 2: a destroyed handle that Windows assigns again must not look owned.
fn reuse(_: &Lab) {
    unsafe {
        let make = || {
            CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        let first = make();
        ShowWindow(first, SW_SHOWNA);
        assert!(hide(first as usize) && owned(first as usize));
        DestroyWindow(first);
        assert!(!owned(first as usize) && !request_show(first as usize));
        // The low word is the handle table slot. The high word counts how often it was used.
        let mut slots = 0;
        for _ in 0..2000 {
            let h = make();
            assert!(!owned(h as usize));
            slots += u32::from(h as usize & 0xffff == first as usize & 0xffff);
            DestroyWindow(h);
        }
        // A marker from another process does not count either.
        let h = make();
        SetPropW(h, w!("vdesk-wm.hidden.1"), 4 as _);
        assert!(!owned(h as usize) && !request_show(h as usize));
        DestroyWindow(h);
        println!("reuse: slot returned {slots} times, never owned");
    }
}
/// Issue 3: a client stalls while it is positioned.
fn hung(lab: &Lab) {
    let healthy = Fixture::new(50, 50, "healthy");
    let mut stuck = Fixture::new(500, 50, "stuck");
    lab.start(0);
    healthy.activate();
    let before = (frame(&healthy), frame(&stuck));
    // The stall starts inside WM_WINDOWPOSCHANGING, after every responsiveness check.
    stuck.send("stall-move 7000");
    pause(50);
    let t = Instant::now();
    let mut times = vec![(
        "resize",
        timed(
            if before.0.x < before.1.x {
                "resizewindow right 60"
            } else {
                "resizewindow left 60"
            },
            None,
        ),
    )];
    wait("healthy client resized", || {
        frame(&healthy).w == before.0.w + 60
    });
    for _ in 0..10 {
        times.push(("status", timed("status", None)));
        pause(20)
    }
    assert_eq!(frame(&stuck), before.1, "stalled client has not moved");
    let hotkey = |key: &str, visible_after: bool| {
        let t = Instant::now();
        let id = keys::shortcut(key).unwrap().id();
        unsafe { PostMessageW(host(), WM_HOTKEY, id as _, 0) };
        wait("hotkey effect", || visible(healthy.id) == visible_after);
        t.elapsed().as_secs_f64() * 1000.
    };
    times.push(("hotkey switch", hotkey("Alt+Shift+F23", false)));
    times.push(("hotkey return", hotkey("Alt+Shift+F24", true)));
    for _ in 0..5 {
        times.push(("switch", timed("workspace 2", Some(1))));
        times.push(("return", timed("workspace 1", Some(1))));
    }
    wait("healthy client usable", || visible(healthy.id));
    times.push(("float", timed("togglefloating", None)));
    times.push(("tile", timed("togglefloating", None)));
    // Windows itself reports the client as hung after five seconds.
    wait("hung state", || unsafe {
        IsHungAppWindow(stuck.id as _) != 0
    });
    for _ in 0..3 {
        times.push(("switch while hung", timed("workspace 2", Some(1))));
        times.push(("return while hung", timed("workspace 1", Some(1))));
    }
    wait("healthy client usable", || visible(healthy.id));
    assert!(t.elapsed() < Duration::from_secs(7), "stall ended early");
    assert_eq!(call("status", None).unwrap()["stalled"], json!([stuck.id]));
    let worst = times.iter().map(|(_, t)| *t).fold(0., f64::max);
    for name in [
        "resize",
        "status",
        "hotkey switch",
        "hotkey return",
        "switch",
        "return",
        "float",
        "tile",
        "switch while hung",
        "return while hung",
    ] {
        let max = times
            .iter()
            .filter(|(n, _)| *n == name)
            .map(|(_, t)| *t)
            .fold(0., f64::max);
        println!("hung: {name} max {max:.1} ms")
    }
    assert!(worst < 250., "worst response {worst:.1} ms");
    // The queued work runs once the client answers.
    wait("stall cleared", || {
        call("status", None).unwrap()["stalled"] == json!([])
    });
    pause(500);
    let (a, b) = (frame(&healthy), frame(&stuck));
    assert!(visible(stuck.id) && !owned(stuck.id));
    assert_eq!(a.overlap(b), 0, "{a:?} {b:?}");
    assert_eq!(a.w + b.w + 6, half(0).w - 12, "{a:?} {b:?}");
    println!("hung: client reconciled after recovery");

    // Quit while a hidden client is stalled.
    call("workspace 2", Some(1)).unwrap();
    wait("hide", || !visible(stuck.id));
    stuck.send("stall 3000");
    pause(30);
    let t = Instant::now();
    assert!(lab.quit().is_err());
    println!(
        "hung: quit and exit {:.1} ms",
        t.elapsed().as_secs_f64() * 1000.
    );
    wait("queued reveal", || visible(stuck.id));
    lab.recover().unwrap();

    // Several clients can stall together.
    let mut many: Vec<_> = (0..4)
        .map(|i| Fixture::new(60 + i * 30, 90, "many"))
        .collect();
    lab.start(0);
    healthy.activate();
    for f in &mut many {
        f.send("stall 2500")
    }
    pause(30);
    let first = timed("togglefloating", None);
    let next = timed("togglefloating", None);
    println!("hung: four new stalls, first command {first:.1} ms, next {next:.1} ms");
    assert!(first < 250. && next < 100.);
    wait("all recover", || {
        call("status", None).unwrap()["stalled"] == json!([])
    });
    assert!(many.iter().all(|f| client(f).unwrap()["floating"] == false));

    // A client that refuses its size is not moved again and again.
    stuck.send("refuse 1");
    stuck.activate();
    grow(30);
    pause(900);
    assert_eq!(bounds(stuck.id).0.w, 333, "client refuses its tile");
    let moves = stuck.moves();
    for i in 0..15 {
        // Title changes cause refreshes.
        stuck.send(&format!("title busy {i}"));
        pause(50)
    }
    pause(500);
    let extra = stuck.moves() - moves;
    println!("hung: {extra} further moves of a refusing client over 15 refreshes");
    assert!(extra <= 1);
    lab.quit().unwrap();
}
/// Issue 2: a window that the shell cloaks because it is on another virtual desktop. Needs a second
/// desktop and creates a temporary one if necessary. The current desktop does not change.
fn desktop(lab: &Lab) {
    let current = winvd::get_current_desktop().unwrap();
    let count = winvd::get_desktops().unwrap().len();
    struct Temporary(winvd::Desktop, winvd::Desktop);
    impl Drop for Temporary {
        fn drop(&mut self) {
            winvd::remove_desktop(self.0, self.1).expect("remove the temporary desktop")
        }
    }
    let _temporary = (count == 1).then(|| Temporary(winvd::create_desktop().unwrap(), current));
    let other = winvd::get_desktops()
        .unwrap()
        .into_iter()
        .find(|d| *d != current)
        .unwrap();
    let f = Fixture::new(60, 60, "desktop");
    let h = windows::Win32::Foundation::HWND(f.id as _);
    for managed in [false, true] {
        winvd::move_window_to_desktop(current, &h).unwrap();
        wait("uncloaked", || cloaked(f.id) == Some(0));
        if managed {
            assert!(hide(f.id));
            wait("hidden", || !visible(f.id));
        }
        winvd::move_window_to_desktop(other, &h).unwrap_or_else(|e| {
            panic!("move fixture to secondary desktop, managed={managed}: {e:?}")
        });
        wait("shell cloak", || cloaked(f.id) == Some(DWM_CLOAKED_SHELL));
        assert!(!hide(f.id), "cloaked windows are left alone");
        lab.recover().unwrap();
        assert!(visible(f.id) && !owned(f.id));
        assert_eq!(cloaked(f.id), Some(DWM_CLOAKED_SHELL));
        assert!(winvd::get_desktop_by_window(h).unwrap() == other);
    }
    drop(f);
    assert!(winvd::get_current_desktop().unwrap() == current);
    println!("desktop: shell-cloaked window kept its desktop, {count} desktops before the test");
}
/// Issue 5: removes a simulated display.
fn removal(lab: &Lab) {
    let (left, right) = (half(0), half(1));
    let x = right.x + 60;
    let home = Fixture::new(60, 60, "home");
    let shown = Fixture::new(x, 60, "shown");
    let full = Fixture::new(x + 20, 80, "float");
    let first = Fixture::new(x + 40, 100, "first");
    let second = Fixture::new(x + 60, 120, "second");
    let float = Fixture::new(x + 80, 140, "float");
    let small = Fixture::new(x + 100, 160, "small");
    let run = |during: &str| {
        lab.displays(&["a", "b"]);
        small.show(SW_SHOWNOACTIVATE);
        wait("restored", || !minimized(small.id));
        // Windows leaves these coordinates alone in the simulation, so set them up again.
        for (i, f) in [&shown, &full, &first, &second, &float, &small]
            .iter()
            .enumerate()
        {
            unsafe {
                SetWindowPos(
                    f.id as _,
                    null_mut(),
                    x + 20 * i as i32,
                    60,
                    400,
                    300,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )
            };
        }
        lab.start(0);
        for f in [&first, &second, &float, &small] {
            assert_eq!(place_of(f), on("SIM2", 1), "{during}");
            f.activate();
            call("movetoworkspace 3", None).unwrap();
        }
        wait("inactive", || {
            !visible(first.id) && !visible(second.id) && !visible(float.id)
        });
        home.activate();
    };
    run("plain");
    // Keep a split ratio and a minimized client on the inactive workspace.
    call("workspace 3", Some(2)).unwrap();
    wait("reveal", || visible(first.id) && visible(small.id));
    small.show(SW_SHOWMINNOACTIVE);
    pause(200);
    first.activate();
    grow(90);
    pause(400);
    let sizes = (frame(&first), frame(&second));
    call("workspace 1", Some(2)).unwrap();
    wait("hide", || !visible(first.id));
    full.show(SW_SHOWNA);
    full.activate();
    call("fullscreen", None).unwrap();
    lab.change_displays(&["a"]);
    for f in [&shown, &full] {
        assert_eq!(place_of(f), on("SIM1", 1));
        assert!(visible(f.id));
        assert!(
            inside(
                f,
                Rect {
                    h: left.h + 8,
                    ..left
                }
            ),
            "{:?}",
            frame(f)
        )
    }
    assert_eq!(client(&full).unwrap()["fullscreen"], true);
    for f in [&first, &second, &float, &small] {
        assert_eq!(place_of(f), on("SIM1", 3));
        assert!(!visible(f.id) && owned(f.id))
    }
    call("workspace 3", Some(1)).unwrap();
    wait("migrated workspace", || {
        [&first, &second, &float, &small]
            .iter()
            .all(|f| visible(f.id))
    });
    pause(600);
    for f in [&first, &second, &float] {
        assert!(inside(f, left), "{:?}", frame(f))
    }
    assert!(
        minimized(small.id) && inside(&small, left),
        "minimized {} {:?}",
        minimized(small.id),
        position(small.id)
    );
    let now = (frame(&first), frame(&second));
    assert_eq!((now.0.w, now.0.h), (sizes.0.w, sizes.0.h), "split ratio");
    assert_eq!((now.1.w, now.1.h), (sizes.1.w, sizes.1.h));
    assert!([first.id, second.id, float.id].contains(&focused()));
    // The display returns first in the order, with another name and other coordinates.
    lab.change_displays(&["b", "a"]);
    for f in [&first, &second, &float, &small] {
        assert_eq!(place_of(f), on("SIM2", 3), "membership follows the display")
    }
    assert_eq!((active(1), active(2)), (1, 3));
    for f in [&first, &second, &float] {
        assert!(inside(f, right), "{:?}", frame(f))
    }
    call("workspace 1", Some(2)).unwrap();
    wait("return", || visible(shown.id) && !visible(first.id));
    pause(400);
    assert!(inside(&shown, right));
    lab.quit().unwrap();
    println!("removal: active, inactive, minimized, floating and fullscreen migrated");

    run("game mode");
    call("game-mode on", None).unwrap();
    lab.change_displays(&["a"]);
    assert!(!visible(first.id), "Game Mode does not reveal windows");
    call("game-mode off", None).unwrap();
    pause(500);
    assert_eq!(place_of(&first), on("SIM1", 3));
    assert_eq!(place_of(&shown), on("SIM1", 1));
    assert!(inside(&shown, left));
    call("workspace 3", Some(1)).unwrap();
    wait("reveal", || visible(first.id) && visible(float.id));
    pause(500);
    assert!(inside(&first, left) && inside(&float, left));
    lab.quit().unwrap();
    println!("removal: Game Mode resume passed");

    run("switch");
    // The display disappears before the daemon handles the switch and before any notification.
    lab.displays(&["a"]);
    let _ = call("workspace 3", Some(2));
    unsafe { PostMessageW(host(), WM_DISPLAYCHANGE, 0, 0) };
    pause(700);
    for f in [&shown, &first, &second, &float] {
        let (monitor, space) = place_of(f);
        assert_eq!(monitor, "SIM1");
        call(&format!("workspace {space}"), Some(1)).unwrap();
        wait("reachable", || visible(f.id));
        pause(400);
        assert!(inside(f, left), "{:?}", frame(f))
    }
    lab.quit().unwrap();
    println!("removal: during a switch passed");

    for (name, end) in [("shutdown", true), ("emergency recovery", false)] {
        run(name);
        // Nothing tells the daemon about the change.
        lab.displays(&["a"]);
        if end {
            lab.quit().unwrap();
        } else {
            lab.kill();
            lab.recover().unwrap();
        }
        for f in [&first, &second, &float] {
            wait("visible", || visible(f.id));
            wait("on a connected display", || inside(f, left));
            assert!(!owned(f.id))
        }
        println!("removal: {name} without the original display passed");
    }
}
/// Issue 4: window lifecycle, minimum sizes and rules.
fn lifecycle(lab: &Lab) {
    let (left, right) = (half(0), half(1));
    let a = Fixture::new(60, 60, "a");
    let b = Fixture::new(90, 90, "b");
    let other = Fixture::new(right.x + 60, 60, "other");
    // This client takes longer to leave the maximized state than the startup recheck.
    b.show(SW_SHOWMAXIMIZED);
    wait("maximized", || zoomed(b.id));
    b.send("stall-restore 900");
    lab.start(0);
    wait("slow startup restore", || {
        !zoomed(b.id) && frame(&a).w + frame(&b).w + 6 == left.w - 12
    });
    println!("lifecycle: slow startup restore tiled");
    let far = frame(&other);
    b.activate();
    pause(100);
    let c = Fixture::new(120, 120, "c");
    wait("open", || client(&c).is_some());
    pause(400);
    // The new client splits the focused tile.
    assert_eq!(frame(&b).x, frame(&c).x);
    assert!(frame(&c).y > frame(&b).y);
    let (top, wide) = (frame(&b), frame(&a));
    b.show(SW_SHOWMINNOACTIVE);
    wait("sibling promotion", || frame(&c).h == left.h - 12);
    b.show(SW_SHOWNOACTIVATE);
    wait("reinsertion", || {
        !minimized(b.id) && frame(&b).h < left.h - 12 && frame(&c).h < left.h - 12
    });
    pause(300);
    assert_eq!(frame(&b).overlap(frame(&c)), 0);
    assert_eq!(frame(&a), wide);
    a.activate();
    a.show(SW_SHOWMAXIMIZED);
    wait("manual maximize", || zoomed(a.id));
    wait("siblings fill", || {
        frame(&b).w.max(frame(&c).w) == left.w - 12 || frame(&b).w + frame(&c).w + 6 == left.w - 12
    });
    assert!(zoomed(a.id));
    a.show(SW_SHOWNOACTIVATE);
    wait("tiled after maximize", || {
        !zoomed(a.id) && frame(&a).overlap(frame(&b)) == 0 && frame(&a).overlap(frame(&c)) == 0
    });
    drop(c);
    wait("close", || {
        frame(&a).overlap(frame(&b)) == 0
            && (frame(&a).w + frame(&b).w + 6 == left.w - 12
                || frame(&a).h + frame(&b).h + 6 == left.h - 12)
    });
    assert_eq!(frame(&other), far, "the other tree is unchanged");
    println!("lifecycle: open, minimize, restore, maximize and close passed {top:?}");

    // Rules use the first match and follow title changes.
    b.send("title float");
    wait("float rule", || client(&b).unwrap()["floating"] == true);
    b.send("title ignore");
    wait("ignore rule", || client(&b).is_none());
    b.send("title b");
    wait("tile rule", || {
        client(&b).is_some_and(|c| c["floating"] == false)
    });
    let mut fixed = Fixture::new(150, 150, "fixed");
    wait("fixed size", || {
        client(&fixed).is_some_and(|c| c["floating"] == true)
    });
    let size = frame(&fixed);
    pause(300);
    assert_eq!(frame(&fixed), size);
    assert_eq!(fixed.moves(), 0);
    println!("lifecycle: rules and non-resizable window passed");

    // Minimum sizes that cannot share the workspace.
    let mut wide: Vec<_> = (0..3)
        .map(|i| {
            let f = Fixture::new(200 + 30 * i, 200, "wide");
            f.send("min 900");
            f
        })
        .collect();
    pause(500);
    a.send("title changed");
    pause(900);
    let tiled = |f: &Fixture| client(f).unwrap()["floating"] == false;
    let count = wide.iter().filter(|f| tiled(f)).count();
    assert!(count <= 1, "{count} clients of 900 px fit in {left:?}");
    let before: Vec<_> = wide.iter_mut().map(Fixture::moves).collect();
    for i in 0..10 {
        a.send(&format!("title again {i}"));
        pause(50)
    }
    pause(400);
    let after: Vec<_> = wide.iter_mut().map(Fixture::moves).collect();
    assert_eq!(before, after, "impossible placement repeated");
    println!("lifecycle: small workspace settled with {count} of 3 large clients tiled");
    lab.quit().unwrap();
}
/// Issue 7: isolation, migration and focus history.
fn spaces(lab: &Lab) {
    let right = half(1);
    let a = Fixture::new(60, 60, "a");
    let b = Fixture::new(90, 90, "b");
    let float = Fixture::new(120, 120, "float");
    let other = Fixture::new(right.x + 60, 60, "other");
    let more = Fixture::new(right.x + 90, 90, "more");
    lab.start(0);
    let far = (frame(&other), frame(&more));
    let unchanged = |step: &str| {
        assert_eq!((frame(&other), frame(&more)), far, "{step}");
        assert!(visible(other.id) && visible(more.id), "{step}");
        assert_eq!(active(2), 1, "{step}")
    };
    a.activate();
    grow(80);
    pause(300);
    let ratio = (frame(&a), frame(&b));
    call("workspace 2", None).unwrap();
    wait("switch", || !visible(a.id) && !visible(b.id));
    unchanged("foreground switch");
    assert_eq!((occupancy(1, 1), occupancy(1, 2)), (3, 0));
    call("workspace 1", Some(1)).unwrap();
    wait("return", || visible(a.id) && visible(b.id));
    wait("last focus", || focused() == a.id);
    pause(300);
    assert_eq!((frame(&a), frame(&b)), ratio, "ratios after returning");
    unchanged("return");
    call("movetoworkspace 2", None).unwrap();
    wait("moved", || !visible(a.id));
    assert_eq!(active(1), 1, "follow is off");
    assert_eq!((occupancy(1, 1), occupancy(1, 2)), (2, 1));
    float.activate();
    let size = frame(&float);
    call("movetoworkspace 2", None).unwrap();
    call("workspace 2", Some(1)).unwrap();
    wait("both", || visible(a.id) && visible(float.id));
    pause(300);
    assert_eq!(frame(&float), size, "floating bounds");
    assert_eq!(client(&float).unwrap()["floating"], true);
    unchanged("moves");
    // Monitor moves keep the floating size and the tiled state.
    float.activate();
    call("movetomonitor right", None).unwrap();
    wait("floating monitor move", || inside(&float, right));
    pause(300);
    assert_eq!(place_of(&float), on("SIM2", 1));
    assert_eq!((frame(&float).w, frame(&float).h), (size.w, size.h));
    assert_eq!((frame(&other), frame(&more)), far, "floating move");
    a.activate();
    call("movetomonitor right", None).unwrap();
    assert_eq!(place_of(&a), on("SIM2", 1), "before the queued move ran");
    wait("tiled monitor move", || inside(&a, right));
    pause(400);
    assert_eq!(place_of(&a), on("SIM2", 1));
    assert_eq!(occupancy(1, 2), 0);
    assert_eq!(occupancy(2, 1), 4);
    assert_eq!(frame(&a).overlap(frame(&other)), 0);
    // An explicit target acts on the other monitor.
    call("workspace 5", Some(1)).unwrap();
    assert_eq!((active(1), active(2)), (5, 1));
    assert!(call("workspace 1", Some(3)).is_err());
    let count = call("workspaces", None).unwrap().as_array().unwrap().len();
    call("workspace create", Some(2)).unwrap();
    call("workspace remove 10", Some(2)).unwrap();
    assert!(call("workspace remove 1", Some(2)).is_err());
    assert_eq!(
        call("workspaces", None).unwrap().as_array().unwrap().len(),
        count
    );
    // Dragging a floating client keeps it floating on the other monitor.
    unsafe {
        SetWindowPos(
            float.id as _,
            null_mut(),
            100,
            100,
            size.w,
            size.h,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
        )
    };
    call("reload", None).unwrap();
    assert_eq!(place_of(&float), on("SIM1", 5));
    assert_eq!(client(&float).unwrap()["floating"], true);
    lab.quit().unwrap();

    lab.configure(json!({"followMovedWindow": true, "createOnDemand": false, "count": 2}));
    lab.start(0);
    b.activate();
    call("movetoworkspace 2", None).unwrap();
    assert_eq!(active(1), 2, "follow is on");
    wait("follow", || visible(b.id) && focused() == b.id);
    assert!(call("workspace 3", Some(1)).is_err());
    assert_eq!((active(1), active(2)), (2, 1));
    // The desktop denies activation while another process holds the foreground lock.
    let locked = unsafe { LockSetForegroundWindow(LSFW_LOCK) } != 0;
    call("workspace 1", Some(1)).unwrap();
    call("workspace 2", Some(1)).unwrap();
    if locked {
        unsafe { LockSetForegroundWindow(LSFW_UNLOCK) };
    }
    assert_eq!(active(1), 2);
    assert_eq!(place_of(&b), on("SIM1", 2));
    println!("spaces: activation lock acquired: {locked}");
    lab.quit().unwrap();
    lab.configure(json!({}));
    println!("spaces: isolation, moves, focus history, bounds and both follow settings passed");
}
/// Issues 12, 19, 21 and 31: shortcut conflicts, failed reloads, focus, resizing and closing.
fn controls(lab: &Lab) {
    let right = half(1);
    let a = Fixture::new(60, 60, "a");
    let b = Fixture::new(90, 90, "b");
    let other = Fixture::new(right.x + 60, 60, "other");
    let reserve = |key: &str| {
        let k = keys::shortcut(key).unwrap();
        unsafe { RegisterHotKey(null_mut(), k.id(), k.mods, k.key) != 0 }
    };
    let release = |key: &str| {
        let k = keys::shortcut(key).unwrap();
        unsafe { UnregisterHotKey(null_mut(), k.id()) };
    };
    let (resume, normal) = ("Alt+Shift+F22", "Alt+Shift+F23");
    assert!(reserve(resume) && reserve(normal), "test shortcuts in use");
    lab.start(0);
    let status = || call("status", None).unwrap();
    assert_eq!(status()["hotkeyConflicts"], json!([resume, normal]));
    assert_eq!(status()["resumeShortcut"], false);
    call("game-mode on", None).unwrap();
    assert_eq!(status()["hotkeyConflicts"], json!([resume]));
    release(resume);
    release(normal);
    call("game-mode off", None).unwrap();
    assert_eq!(status()["hotkeyConflicts"], json!([]));
    assert_eq!(status()["resumeShortcut"], true);
    assert!(!reserve(resume) && !reserve(normal));
    println!("controls: conflicts, CLI fallback and registration after resume passed");

    call("workspace 2", Some(1)).unwrap();
    wait("hidden", || !visible(a.id) && !visible(b.id));
    let config = lab.folder.join(".config/vdesk-wm/config.json");
    std::fs::write(config, r#"{"keybindings":{"Alt++":"quit"}}"#).unwrap();
    wait("rejected config", || status()["error"].is_string());
    assert!(!visible(a.id) && !reserve(normal), "last valid settings");
    lab.configure(json!({}));
    wait("accepted config", || status()["error"].is_null());
    call("workspace 1", Some(1)).unwrap();
    wait("return", || visible(a.id) && visible(b.id));
    println!("controls: a failed reload kept hidden windows and settings");

    let (first, last) = if frame(&a).x < frame(&b).x {
        (&a, &b)
    } else {
        (&b, &a)
    };
    last.activate();
    let far = frame(&other);
    for (step, expected) in [("right", &other), ("left", last), ("left", first)] {
        call(&format!("movefocus {step}"), None).unwrap();
        wait("directional focus", || focused() == expected.id)
    }
    assert!(call("movefocus left", None).is_err());
    assert_eq!(focused(), first.id);
    assert_eq!((frame(&other), active(1), active(2)), (far, 1, 1));
    println!("controls: focus crossed displays and returned");

    for f in [first, last] {
        f.activate();
        let width = frame(f).w;
        for step in [50, -50] {
            for _ in 0..3 {
                call(&format!("resizewindow width {step}"), None).unwrap();
            }
            let expected = if step > 0 { width + 150 } else { width };
            wait("width", || frame(f).w == expected)
        }
    }
    println!("controls: width steps passed on both sides of a split");

    last.send("keep-open 1");
    pause(50);
    let size = frame(first);
    call("closewindow", None).unwrap();
    pause(400);
    assert!(visible(last.id) && client(last).is_some());
    assert_eq!(frame(first), size, "a refused close keeps the tile");
    last.send("keep-open 0");
    last.send("stall 1000");
    pause(50);
    assert!(timed("closewindow", None) < 250.);
    assert!(timed("status", None) < 250.);
    wait("closed", || client(last).is_none());
    wait("neighbor fills the workspace", || frame(first).w > size.w);
    println!("controls: close request, refusal and stalled close passed");
    lab.quit().unwrap();
}
/// Moves off-screen windows on the real displays, including the maximized case.
fn offscreen(lab: &Lab) {
    let f = Fixture::new(60, 60, "offscreen");
    let displays = monitors();
    let away = displays.iter().map(|m| m.full.x + m.full.w).max().unwrap() + 500;
    for cmd in [SW_SHOWNOACTIVATE, SW_SHOWMINNOACTIVE, SW_SHOWMAXIMIZED] {
        f.show(cmd);
        pause(300);
        let h = f.id as HWND;
        unsafe {
            if cmd == SW_SHOWMINNOACTIVE {
                let mut p: WINDOWPLACEMENT = std::mem::zeroed();
                p.length = size_of::<WINDOWPLACEMENT>() as _;
                GetWindowPlacement(h, &mut p);
                p.rcNormalPosition.left += away;
                p.rcNormalPosition.right += away;
                p.showCmd = SW_SHOWMINNOACTIVE as _;
                SetWindowPlacement(h, &p);
            } else {
                SetWindowPos(h, null_mut(), away, 60, 600, 400, SWP_NOACTIVATE);
            }
        }
        assert!(hide(f.id));
        wait("hidden", || !visible(f.id));
        let lost = locate(position(f.id), &displays).is_none();
        let mut c = lab.command("vdesk-wmctl.exe");
        c.env_remove("VDESK_WM_TEST_MONITORS").arg("recover");
        assert!(c.status().unwrap().success());
        wait("reachable", || {
            visible(f.id) && locate(position(f.id), &displays).is_some()
        });
        pause(300);
        assert_eq!(minimized(f.id), cmd == SW_SHOWMINNOACTIVE);
        assert_eq!(zoomed(f.id), cmd == SW_SHOWMAXIMIZED);
        println!("offscreen: show command {cmd}, off every display before recovery: {lost}");
        f.show(SW_SHOWNOACTIVATE);
        pause(300);
        assert!(locate(position(f.id), &displays).is_some())
    }
}
/// Ends the daemon and every fixture with this process, even when it is killed.
fn contain() {
    unsafe {
        let job = CreateJobObjectW(null(), null());
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = size_of_val(&info) as _;
        assert!(
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw const info).cast(),
                size
            ) != 0
                && AssignProcessToJobObject(job, GetCurrentProcess()) != 0
        );
    }
}
fn main() {
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "child") {
        return child(&args[1..]);
    }
    if !cfg!(debug_assertions) {
        panic!("use a debug build")
    }
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "desktop" | "crash"))
    {
        assert!(
            std::env::var("VDESK_WM_ISOLATED_DESKTOP").as_deref() == Ok("1"),
            "These scenarios coincided with Explorer crashes. Run only in a disposable Windows VM. See TESTING.md."
        );
    }
    let tasks = Command::new("tasklist").output().unwrap().stdout;
    let tasks = String::from_utf8_lossy(&tasks).to_lowercase();
    for other in ["astur", "komorebi", "glazewm", "fancywm", "whim"] {
        assert!(!tasks.contains(other), "stop {other} before testing")
    }
    contain();
    drop(ipc::lock().expect("stop vdesk-wm before testing"));
    let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let run = Command::new("reg")
        .args(["query", key, "/v", "vdesk-wm"])
        .output()
        .unwrap();
    assert!(!run.status.success(), "disable launch at login first");
    let lab = Lab::new();
    type Scenario = fn(&Lab);
    let all: [(&str, Scenario); 9] = [
        ("crash", crash),
        ("reuse", reuse),
        ("hung", hung),
        ("removal", removal),
        ("lifecycle", lifecycle),
        ("spaces", spaces),
        ("controls", controls),
        ("offscreen", offscreen),
        ("desktop", desktop),
    ];
    for (name, scenario) in all {
        if args.is_empty() && !matches!(name, "desktop" | "crash") || args.iter().any(|a| a == name)
        {
            lab.displays(&["a", "b"]);
            scenario(&lab);
            println!("{name}: passed\n")
        }
    }
}
