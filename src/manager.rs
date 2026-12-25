use crate::{platform::*, pointer::*};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex, mpsc::SyncSender},
    time::{Duration, Instant},
};
use vdesk_wm::{config::*, gesture::*, ipc::*, layout::*, screen::*, state::*, visibility::*};
use windows_sys::Win32::{
    Foundation::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// Posted with a window handle once a stalled client answers.
pub const RESPONDED: u32 = WM_APP + 7;
pub const SETTLE: usize = 6;
pub const RESTORE: usize = 5;
/// Follows the pointer during a gesture.
pub const FOLLOW: usize = 7;
/// Longest wait for revealed windows during a switch.
const REVEAL: Duration = Duration::from_millis(60);
/// Stops asking for minimum sizes in one refresh after this long.
const PROBES: Duration = Duration::from_millis(60);
/// Longest wait for hidden windows during shutdown.
const SHUTDOWN: Duration = Duration::from_millis(500);

unsafe extern "system" fn responded(h: HWND, _: u32, host: usize, _: isize) {
    unsafe {
        PostMessageW(host as _, RESPONDED, h as _, 0);
    }
}
/// A queued `SW_SHOWNA`. `hidden` records that the earlier hide finished.
struct Reveal {
    tries: u8,
    hidden: bool,
}
/// What a refresh reacts to. It selects the animation.
#[derive(Clone, Copy, PartialEq)]
pub enum Change {
    Instant,
    Event,
    Op(Op),
}
/// A window that the user holds. The manager leaves its position alone.
struct Drag {
    id: usize,
    /// Bounds of a tile before Windows started to move or resize it.
    start: Option<Rect>,
}
/// A move or resize with the configured modifier and button.
struct Gesture {
    id: usize,
    kind: Kind,
    origin: Point,
    start: Rect,
    minimum: (i32, i32),
    sides: Vec<&'static str>,
    /// The tree before a tile resize.
    tree: Option<Tree>,
    tiled: bool,
    applied: Point,
}
struct Motion {
    id: usize,
    start: Rect,
    end: Rect,
}
pub struct Manager {
    pub hwnd: HWND,
    pub config: Config,
    pub pause: Pause,
    startup: bool,
    displays: Vec<Monitor>,
    state: State,
    desktops: Vec<u128>,
    reveals: HashMap<usize, Reveal>,
    stalled: HashSet<usize>,
    launched: Instant,
    /// Monitor of the last selected empty workspace, while the host window has the focus.
    empty: Option<String>,
    keys: HashMap<i32, Task>,
    conflicts: Vec<String>,
    border: BorderWindow,
    motions: Vec<Motion>,
    start: Instant,
    /// Animation time of the last layout change. Corrections of that layout use it again.
    duration: u64,
    drag: Option<Drag>,
    gesture: Option<Gesture>,
    pointer: Option<Pointer>,
    /// Why the last shortcut or launch failed.
    failure: Arc<Mutex<Option<String>>>,
    pub listeners: Vec<SyncSender<Reply>>,
    last: Value,
    pub error: Option<String>,
    backend: Option<String>,
    pub quitting: bool,
}
fn native<T>(r: winvd::Result<T>) -> Result<T, String> {
    r.map_err(|e| format!("winvd: {e:?}"))
}
fn guid(id: u128) -> windows::core::GUID {
    windows::core::GUID::from_u128(id)
}
fn wh(id: usize) -> windows::Win32::Foundation::HWND {
    windows::Win32::Foundation::HWND(id as _)
}
fn activate(id: usize) -> Reply {
    if focus(id) {
        Ok(json!(true))
    } else {
        Err("Windows denied the activation".into())
    }
}
impl Manager {
    pub fn new(hwnd: HWND, c: Config) -> Result<Self, String> {
        let mut m = Self {
            hwnd,
            config: c.clone(),
            pause: Pause::default(),
            startup: true,
            displays: vec![],
            state: State::default(),
            desktops: vec![],
            reveals: HashMap::new(),
            stalled: HashSet::new(),
            launched: Instant::now(),
            empty: None,
            keys: HashMap::new(),
            conflicts: vec![],
            border: BorderWindow::new(),
            motions: vec![],
            start: Instant::now(),
            duration: 0,
            drag: None,
            gesture: None,
            pointer: None,
            failure: Arc::default(),
            listeners: vec![],
            last: Value::Null,
            error: None,
            backend: None,
            quitting: false,
        };
        m.configure(c, true)?;
        Ok(m)
    }
    fn native(&self) -> bool {
        self.config.workspaces.mode == Mode::Native
    }
    fn stopped(&self) -> bool {
        self.pause.stopped() || self.backend.is_some()
    }
    fn configure(&mut self, c: Config, first: bool) -> Result<(), String> {
        if self.config.workspaces.mode != c.workspaces.mode {
            return Err("workspace mode change requires restart".into());
        }
        let startup_changed = first || self.config.launch_at_login != c.launch_at_login;
        if startup_changed {
            startup(c.launch_at_login)?
        }
        if (first || self.config.show_tray_icon != c.show_tray_icon)
            && !tray(self.hwnd, c.show_tray_icon)
            && c.show_tray_icon
        {
            if startup_changed && !first {
                startup(self.config.launch_at_login)?
            }
            return Err("tray registration failed".into());
        }
        if !self.native() && c.workspaces.count != self.config.workspaces.count {
            self.state.resize(c.workspaces.count)
        }
        self.cancel_gesture();
        self.config = c;
        self.register();
        Ok(())
    }
    pub fn reload(&mut self, force: bool) -> Reply {
        let config = Config::read();
        if !force && config.as_ref().is_ok_and(|c| *c == self.config) {
            self.error = None;
            return Ok(json!(true));
        }
        let result = config.and_then(|c| self.configure(c, false));
        self.error = result.clone().err();
        result?;
        self.refresh(Change::Instant);
        Ok(json!(true))
    }
    fn register(&mut self) {
        unsafe {
            for (id, _) in self.keys.drain() {
                UnregisterHotKey(self.hwnd, id);
            }
            self.conflicts.clear();
            for key in self.config.hotkeys().unwrap_or_default() {
                if self.stopped() && !key.task.resumes() {
                    continue;
                }
                let id = key.shortcut.id();
                let mods = key.shortcut.mods | if key.repeat { 0 } else { MOD_NOREPEAT };
                if RegisterHotKey(self.hwnd, id, mods, key.shortcut.key) == 0 {
                    self.conflicts.push(key.name);
                } else {
                    self.keys.insert(id, key.task);
                }
            }
        }
        let g = &self.config.gestures;
        let wanted =
            g.enabled && (g.move_button, g.resize_button) != (Button::Disabled, Button::Disabled);
        let settings = g.modifiers().ok().filter(|_| wanted && !self.stopped());
        let buttons = Buttons {
            movement: g.move_button,
            resize: g.resize_button,
        };
        if settings.is_some() && self.pointer.is_none() {
            self.pointer = Some(Pointer::new(self.hwnd))
        }
        if let Some(p) = &self.pointer {
            p.configure(settings.map(|mods| (mods, buttons)))
        }
    }
    pub fn shortcut(&mut self, id: i32) {
        let Some(task) = self.keys.get(&id).cloned() else {
            return;
        };
        *self.failure.lock().unwrap() = None;
        match task {
            Task::Command(s) => {
                if let Err(e) = self.command(&s, None) {
                    *self.failure.lock().unwrap() = Some(format!("{s}: {e}"))
                }
            }
            Task::Launch { program, args } => launch(program, args, self.failure.clone()),
        }
    }
    fn key(&self, m: &Monitor) -> Key {
        self.state.key(&m.id)
    }
    /// The monitor a client belongs to, the one another window is on, or the one with the cursor.
    fn monitor_of(&self, id: usize) -> Option<&Monitor> {
        let known = if id == self.hwnd as usize {
            self.empty.as_ref()
        } else {
            self.state.clients.get(&id).map(|w| &w.key.0)
        };
        known
            .and_then(|name| self.displays.iter().find(|m| m.id == *name))
            .or_else(|| (id != 0).then(|| locate(position(id), &self.displays))?)
            .or_else(|| cursor(&self.displays))
    }
    fn device<'a>(&'a self, id: &'a str) -> &'a str {
        self.displays
            .iter()
            .find(|m| m.id == id)
            .map_or(id, |m| &m.name)
    }
    /// Changes membership. Keeps restore positions inside the new monitor.
    fn assign(&mut self, id: usize, key: Key, work: Rect) {
        self.state.migrate(id, key);
        let w = self.state.clients.get_mut(&id).unwrap();
        w.original = w.original.clamp(work);
        w.full = w.full.map(|r| r.clamp(work))
    }
    /// Leaves a client alone until it answers a message sent in the background.
    fn stall(&mut self, id: usize) {
        if !self.stalled.contains(&id)
            && unsafe {
                SendMessageCallbackW(id as _, WM_NULL, 0, 0, Some(responded), self.hwnd as _)
            } != 0
        {
            self.stalled.insert(id);
        }
    }
    pub fn responded(&mut self, id: usize) {
        if self.stalled.remove(&id) {
            self.refresh(Change::Event);
            unsafe {
                SetTimer(self.hwnd, SETTLE, 100, None);
            }
        }
    }
    fn conceal(&mut self, id: usize) -> bool {
        let w = self.state.clients.get_mut(&id).unwrap();
        if process(id).is_none_or(|(pid, _)| pid != w.pid) || !hide(id) {
            return false;
        }
        w.hiding = true;
        self.reveals.remove(&id);
        true
    }
    /// Queues every reveal first, then waits a bounded time for the windows to appear.
    fn reveal(&mut self, ids: &[usize]) {
        let start = Instant::now();
        let mut waiting = vec![];
        for &id in ids {
            // A quick reversal can arrive before the hide ran. Let it finish so focus stays.
            while self.state.clients.get(&id).is_some_and(|w| w.hiding)
                && visible(id)
                && !self.stalled.contains(&id)
                && start.elapsed() < REVEAL
            {
                std::thread::yield_now()
            }
            if let Some(w) = self.state.clients.get_mut(&id) {
                w.hiding = false
            }
            let hidden = !visible(id);
            if let Some(r) = self.reveals.get_mut(&id) {
                r.hidden |= hidden;
                if r.hidden && !hidden {
                    release(id);
                    self.reveals.remove(&id);
                }
                continue;
            }
            let queued = request_show(id);
            self.reveals.insert(id, Reveal { tries: 0, hidden });
            if hidden && queued {
                waiting.push(id)
            }
        }
        if !waiting.is_empty() {
            let late = reveal(waiting.clone(), REVEAL.saturating_sub(start.elapsed()));
            for id in waiting {
                if late.contains(&id) {
                    self.stall(id)
                } else {
                    self.reveals.remove(&id);
                }
            }
        }
        if !self.reveals.is_empty() {
            unsafe {
                SetTimer(self.hwnd, SETTLE, 100, None);
            }
        }
    }
    fn unresolved(&self) -> Vec<Hidden> {
        self.reveals
            .keys()
            .filter(|&&id| owned(id) && !visible(id))
            .map(|&id| Hidden::new(id))
            .collect()
    }
    /// Reveals every hidden window and reports the ones that did not appear.
    pub fn shutdown(&mut self) -> Vec<Hidden> {
        let hidden = recover(SHUTDOWN);
        for (id, w) in self.state.clients.drain() {
            if let Some(r) = w.full
                && process(id).is_some_and(|(p, _)| p == w.pid)
            {
                let r = match (locate(r, &self.displays), primary(&self.displays)) {
                    (None, Some(m)) => r.clamp(m.work),
                    _ => r,
                };
                place(id, r)
            }
        }
        let log = path().with_file_name("recovery.log");
        if !hidden.is_empty() {
            let _ = std::fs::write(log, summary(&hidden));
        }
        hidden
    }
    fn discover(&mut self) -> Result<(), String> {
        let native_mode = self.native();
        let current = if native_mode {
            self.desktops = native(winvd::get_desktops())?
                .iter()
                .map(|d| native(d.get_id()).map(|g| g.to_u128()))
                .collect::<Result<_, _>>()?;
            let current = native(native(winvd::get_current_desktop())?.get_id())?.to_u128();
            if !self.desktops.contains(&current) {
                return Err("unknown current desktop".into());
            }
            current
        } else {
            1
        };
        for m in &self.displays {
            self.state
                .connect(&m.id, current, self.config.workspaces.count);
        }
        if native_mode {
            for n in self.state.active.values_mut() {
                *n = current
            }
        }
        let held = self.held();
        let ids = windows();
        for id in self.state.clients.keys().copied().collect::<Vec<_>>() {
            let w = &self.state.clients[&id];
            if !ids.contains(&id)
                || (!visible(id) && !owned(id))
                || process(id).is_none_or(|(p, _)| p != w.pid)
            {
                self.state.detach(id);
                continue;
            }
            if native_mode {
                let desk =
                    native(native(winvd::get_desktop_by_window(wh(id)))?.get_id())?.to_u128();
                if desk != w.key.1 {
                    let key = (w.key.0.clone(), desk);
                    self.state.migrate(id, key);
                }
            }
        }
        self.stalled.retain(|id| ids.contains(id));
        self.reveals.retain(|&id, _| owned(id));
        let missing: HashSet<_> = self
            .state
            .clients
            .values()
            .map(|w| w.key.0.clone())
            .filter(|id| self.displays.iter().all(|m| m.id != *id))
            .collect();
        for from in missing {
            let to = primary(&self.displays).unwrap();
            self.state.disconnect(&from, &to.id, to.work)
        }
        let mut returning = vec![];
        for &id in ids.iter().filter(|&&id| owned(id)) {
            if let Some(w) = self.state.clients.get_mut(&id)
                && self
                    .state
                    .active
                    .get(&w.key.0)
                    .is_none_or(|n| *n != w.key.1)
            {
                self.reveals.remove(&id);
                if !visible(id) {
                    w.hiding = false
                } else if !w.hiding && cloaked(id) == Some(0) {
                    // The application showed a window that the manager had hidden.
                    w.hiding = hide(id)
                }
            } else {
                returning.push(id)
            }
        }
        self.reveal(&returning);
        for id in ids {
            let known = self.state.clients.get(&id);
            if cloaked(id) != Some(0)
                || owned(id)
                    && (!visible(id) || known.is_some_and(|w| !self.state.is_active(&w.key)))
            {
                continue;
            }
            let Some((pid, rule)) = inspect(id, &self.config, known.is_some()) else {
                self.state.detach(id);
                continue;
            };
            if native_mode
                && native(native(winvd::get_desktop_by_window(wh(id)))?.get_id())?.to_u128()
                    != current
            {
                continue;
            }
            let at = locate(position(id), &self.displays);
            if let Some(w) = known {
                if let Some(m) = at
                    && m.id != w.key.0
                    && !w.moving
                    && held != Some(id)
                {
                    let (key, work) = (self.key(m), m.work);
                    self.assign(id, key, work)
                } else if !self.state.is_active(&w.key) {
                    self.conceal(id);
                    continue;
                }
            } else {
                let Some(m) = at.or_else(|| cursor(&self.displays)) else {
                    continue;
                };
                let mut w = Client::new(pid, self.key(m), rule, bounds(id).1.clamp(m.work));
                w.moving = at.is_none();
                self.state.clients.insert(id, w);
            }
            let w = self.state.clients.get_mut(&id).unwrap();
            if rule != w.rule {
                w.rule = rule;
                w.float = rule == Action::Float
            }
        }
        Ok(())
    }
    fn automatic(&self, fg: usize) -> bool {
        let c = &self.config.game_mode;
        c.auto_detect
            && (process(fg).is_some_and(|(_, path)| game(&self.config, &path))
                || c.detect_fullscreen
                    && self.state.clients.get(&fg).is_none_or(|w| w.full.is_none())
                    && self.displays.iter().any(|m| fullscreen(fg, m))
                    && inspect(fg, &self.config, false).is_some())
    }
    pub fn refresh(&mut self, change: Change) {
        let old = self.stopped();
        let tiled = self.state.tiled();
        let displays = monitors();
        if !displays
            .iter()
            .map(|m| (&m.id, m.full))
            .eq(self.displays.iter().map(|m| (&m.id, m.full)))
        {
            // Coordinates can now belong to another display. Membership decides until windows move.
            for w in self.state.clients.values_mut() {
                w.moving = true
            }
        }
        self.displays = displays;
        let fg = foreground();
        self.pause.automatic = self.automatic(fg);
        let active = self.state.active.clone();
        if !self.pause.stopped() && !self.displays.is_empty() {
            self.backend = self.discover().err();
            if self.backend.is_some() {
                unsafe {
                    SetTimer(self.hwnd, 4, 3000, None);
                }
            }
        }
        if old != self.stopped() {
            self.register()
        }
        if self.stopped() {
            self.cancel_gesture();
            self.drag = None;
            // Suspension must not leave a window halfway.
            self.finish();
            self.border.draw(0, &self.config.border);
            return;
        }
        let startup = std::mem::take(&mut self.startup);
        if self.restore_maximized(startup) && startup {
            return;
        }
        let clients = &self.state.clients;
        self.drag.take_if(|d| !clients.contains_key(&d.id));
        if self
            .gesture
            .as_ref()
            .is_some_and(|g| !clients.contains_key(&g.id))
        {
            self.cancel_gesture()
        }
        let instant = startup || change == Change::Instant || old || active != self.state.active;
        let mut targets = vec![];
        let mut focus_targets = vec![];
        let probes = Instant::now();
        let near = self.monitor_of(fg).map(|m| m.id.clone());
        for m in self.displays.clone() {
            let key = self.key(&m);
            let l = self.config.layout.clone();
            let area = m.work.inset(l.outer_gap);
            let ids = self.state.members(&key);
            for &id in &ids {
                let w = self.state.clients.get_mut(&id).unwrap();
                // Keep the slot of a client that cannot answer yet.
                if self.stalled.contains(&id) || self.reveals.contains_key(&id) {
                    continue;
                }
                w.maximal = zoomed(id) || fullscreen(id, &m);
                let tiled = !w.float
                    && w.full.is_none()
                    && !minimized(id)
                    && !w.maximal
                    && visible(id)
                    && cloaked(id) == Some(0);
                self.state.tile(id, tiled, area, &l);
                if tiled && probes.elapsed() < PROBES {
                    match minimum(id) {
                        Some(size) => self.state.clients.get_mut(&id).unwrap().minimum = size,
                        None => self.stall(id),
                    }
                }
            }
            let space = self.state.spaces.entry(key.clone()).or_default();
            if active.get(&m.id).is_some_and(|previous| *previous != key.1)
                && space.focus != 0
                && near.as_ref() == Some(&m.id)
            {
                focus_targets.push(space.focus);
            } else if ids.contains(&fg) {
                space.focus = fg
            }
            targets.extend(self.state.arrange(&key, area, &l));
            for id in ids {
                let w = self.state.clients.get_mut(&id).unwrap();
                if w.tiled
                    || !w.moving
                    || self.stalled.contains(&id)
                    || self.reveals.contains_key(&id)
                {
                    continue;
                }
                let near = locate(position(id), &self.displays).is_some_and(|d| d.id == m.id);
                if near && w.full.is_none() {
                    w.moving = false;
                    w.goal = None
                } else if zoomed(id) || minimized(id) {
                    if w.goal.is_none() {
                        w.goal = Some(Goal::new(m.work));
                        reach(id, m.work)
                    }
                } else {
                    let planned = w.goal.as_ref().map(|g| g.target);
                    targets.push((
                        id,
                        if w.full.is_some() {
                            m.full
                        } else {
                            planned
                                .filter(|r| r.overlap(m.full) > 0)
                                .unwrap_or_else(|| bounds(id).1.clamp(m.work))
                        },
                    ))
                }
            }
        }
        let now = self.state.tiled();
        let op = match change {
            Change::Op(op) => Some(op),
            _ if now.difference(&tiled).next().is_some() => Some(Op::Insert),
            _ if tiled.difference(&now).next().is_some() => Some(Op::Remove),
            _ => None,
        };
        let same = targets.iter().all(|(id, r)| {
            let goal = &self.state.clients[id].goal;
            goal.as_ref().is_some_and(|g| g.target == *r)
        });
        let duration = if instant {
            0
        } else {
            let last = same.then_some(self.duration);
            self.config.animations.transition(op, last)
        };
        self.position(targets, duration);
        for id in focus_targets {
            if self.state.clients.contains_key(&id)
                && visible(id)
                && !minimized(id)
                && cloaked(id) == Some(0)
            {
                focus(id);
            }
        }
        if let Some(p) = &self.pointer {
            let clients = &self.state.clients;
            let ready = clients.iter().filter(|(id, w)| {
                self.state.is_active(&w.key)
                    && w.full.is_none()
                    && !w.maximal
                    && !self.stalled.contains(id)
            });
            p.publish(ready.map(|(&id, _)| id).collect())
        }
        self.draw();
        let data = self.workspaces();
        if data != self.last {
            self.listeners
                .retain(|tx| tx.try_send(Ok(data.clone())).is_ok());
            self.last = data
        }
    }
    /// Restores windows that were maximized before launch. Returns whether any are still pending.
    fn restore_maximized(&mut self, startup: bool) -> bool {
        // Slow clients can take seconds. Give up later so a client that refuses is not polled forever.
        let waiting = self.launched.elapsed() < Duration::from_secs(10);
        let mut pending = false;
        for (&id, w) in &mut self.state.clients {
            if startup && !w.float && !minimized(id) && visible(id) && cloaked(id) == Some(0) {
                w.restoring =
                    zoomed(id) && unsafe { ShowWindowAsync(id as _, SW_SHOWNOACTIVATE) != 0 }
            }
            w.restoring &= waiting && zoomed(id);
            pending |= w.restoring
        }
        if pending {
            // A restore can emit only location events.
            unsafe {
                SetTimer(self.hwnd, RESTORE, 150, None);
            }
        }
        pending
    }
    /// Handles a location change of the foreground window.
    pub fn geometry(&mut self) -> bool {
        self.draw();
        let fg = foreground();
        let maximal = zoomed(fg) || self.displays.iter().any(|m| fullscreen(fg, m));
        self.pause.automatic != self.automatic(fg)
            || !self.stopped()
                && self
                    .state
                    .clients
                    .get(&fg)
                    .is_some_and(|w| w.full.is_none() && w.maximal != maximal)
    }
    fn cancel(&mut self) {
        unsafe {
            KillTimer(self.hwnd, 1);
        }
        self.motions.clear()
    }
    /// Ends an animation at its final layout.
    fn finish(&mut self) {
        for m in std::mem::take(&mut self.motions) {
            place(m.id, m.end)
        }
        self.cancel()
    }
    fn held(&self) -> Option<usize> {
        let gesture = self.gesture.as_ref();
        let gesture = gesture.filter(|g| !g.tiled || g.kind == Kind::Move);
        gesture.map(|g| g.id).or(self.drag.as_ref().map(|d| d.id))
    }
    /// Where a window is, or where a running layout change puts it.
    fn frame(&self, id: usize) -> Rect {
        let tile = self.state.clients.get(&id).filter(|w| w.tiled);
        tile.and_then(|w| w.goal.as_ref())
            .map_or_else(|| bounds(id).1, |g| g.target)
    }
    fn area(&self, key: &Key) -> Option<Rect> {
        let m = self.displays.iter().find(|m| m.id == key.0)?;
        Some(m.work.inset(self.config.layout.outer_gap))
    }
    /// Places one workspace at once, without looking for other changes.
    fn relayout(&mut self, key: &Key, area: Rect) {
        // Animations on other displays must not stop halfway.
        self.finish();
        let targets = self.state.arrange(key, area, &self.config.layout);
        self.position(targets, 0)
    }
    /// Windows started to move or resize a window.
    pub fn drag_start(&mut self, id: usize, now: Rect) {
        if self.stopped() || self.gesture.is_some() {
            return;
        }
        let Some(w) = self.state.clients.get_mut(&id) else {
            return;
        };
        if !w.tiled {
            w.goal = None
        }
        let start = w.tiled.then_some(now);
        self.motions.retain(|m| m.id != id);
        self.drag = Some(Drag { id, start })
    }
    /// Keeps a native resize of a tile in the tree. Everything else returns to its slot.
    pub fn drag_end(&mut self) {
        let mut change = Change::Event;
        if let Some(d) = self.drag.take()
            && let Some(start) = d.start
            && let Some(w) = self.state.clients.get(&d.id)
            && w.tiled
            && Self::usable(d.id)
            && !zoomed(d.id)
            && let Some(area) = self.area(&w.key)
        {
            let now = bounds(d.id).1;
            let sides = start.resized(now);
            change = Change::Op(Op::Move);
            if !sides.is_empty() {
                let l = &self.config.layout;
                self.state.drag_tile(d.id, area, l, now, &sides);
                // A long drag can cover another display. The tile stays on this one.
                self.state.clients.get_mut(&d.id).unwrap().moving = true;
                change = Change::Op(Op::Resize)
            }
        }
        self.refresh(change)
    }
    pub fn gesture_signals(&mut self) {
        while let Some(signal) = self
            .pointer
            .as_ref()
            .and_then(|p| p.signals.try_recv().ok())
        {
            match signal {
                Signal::Start { id, kind, origin } => {
                    self.revert_gesture();
                    if !self.start_gesture(id, kind, origin)
                        && let Some(p) = &self.pointer
                    {
                        p.cancel()
                    }
                }
                Signal::End(at) => self.end_gesture(at),
                Signal::Click(_) => {}
            }
        }
    }
    fn start_gesture(&mut self, id: usize, kind: Kind, origin: Point) -> bool {
        if self.stopped() || self.stalled.contains(&id) || self.reveals.contains_key(&id) {
            return false;
        }
        let Some(w) = self.state.clients.get(&id) else {
            return false;
        };
        if !self.state.is_active(&w.key) || !Self::usable(id) || zoomed(id) || w.full.is_some() {
            return false;
        }
        let (tiled, key) = (w.tiled, w.key.clone());
        let Some(area) = self.area(&key) else {
            return false;
        };
        self.finish();
        let start = self.frame(id);
        let (mut sides, mut tree, mut size) = (vec![], None, (0, 0));
        if kind == Kind::Resize {
            let grip = start.grip(origin);
            if tiled {
                sides = self.state.handles(id, area, &self.config.layout, grip);
                tree = self.state.spaces.get(&key).map(|s| s.tree.clone())
            } else {
                let Some(found) = minimum(id) else {
                    self.stall(id);
                    return false;
                };
                size = found;
                sides = grip.into()
            }
        }
        if !tiled {
            self.state.clients.get_mut(&id).unwrap().goal = None
        }
        self.gesture = Some(Gesture {
            id,
            kind,
            origin,
            start,
            minimum: size,
            sides,
            tree,
            tiled,
            applied: origin,
        });
        mask();
        if foreground() != id {
            focus(id);
        }
        unsafe {
            SetTimer(self.hwnd, FOLLOW, 10, None);
        }
        true
    }
    pub fn follow(&mut self) {
        if self.gesture.is_some() && escape() {
            let id = self.gesture.as_ref().map(|g| g.id);
            self.cancel_gesture();
            // Alt+Escape also sends the window behind the others.
            id.map(focus);
            return;
        }
        if let Some(p) = &self.pointer {
            let at = p.point();
            self.apply_gesture(at)
        }
    }
    fn apply_gesture(&mut self, at: Point) {
        let Some(g) = self.gesture.as_mut().filter(|g| g.applied != at) else {
            return;
        };
        g.applied = at;
        let d = (at.0 - g.origin.0, at.1 - g.origin.1);
        let id = g.id;
        if g.kind == Kind::Move {
            return slide(id, g.start.x + d.0, g.start.y + d.1);
        }
        let pull = |r: Rect, side: &&str| r.pull(side, d, g.minimum);
        let to = g.sides.iter().fold(g.start, pull);
        if !g.tiled {
            return place(id, to);
        }
        let sides = g.sides.clone();
        if let Some(w) = self.state.clients.get(&id).filter(|w| w.tiled)
            && let key = w.key.clone()
            && let Some(area) = self.area(&key)
            && self
                .state
                .drag_tile(id, area, &self.config.layout, to, &sides)
        {
            self.relayout(&key, area)
        }
    }
    fn release_gesture(&mut self) -> Option<Gesture> {
        unsafe {
            KillTimer(self.hwnd, FOLLOW);
        }
        self.gesture.take()
    }
    fn end_gesture(&mut self, at: Point) {
        self.apply_gesture(at);
        let Some(g) = self.release_gesture() else {
            return;
        };
        if !g.tiled || !self.state.clients.get(&g.id).is_some_and(|w| w.tiled) {
            return self.refresh(Change::Event);
        }
        if g.kind == Kind::Resize {
            // Every step placed the tiles already.
            return self.refresh(Change::Event);
        }
        let change = Change::Op(self.drop_tile(g.id, at));
        self.refresh(change)
    }
    /// Swaps a tile with the one under the pointer, or moves it to the display there.
    fn drop_tile(&mut self, id: usize, at: Point) -> Op {
        let from = self.state.clients[&id].key.clone();
        let display = self.displays.iter().find(|m| m.full.contains(at)).cloned();
        let to = display.as_ref().map_or(from.clone(), |m| self.key(m));
        let mut others = self.state.members(&to);
        others.retain(|&i| i != id && self.state.clients[&i].tiled && self.frame(i).contains(at));
        let mut op = Op::Move;
        if to == from {
            if let (Some(&other), Some(space)) = (others.first(), self.state.spaces.get_mut(&from))
            {
                space.tree.swap(id, other);
                op = Op::Swap
            }
        } else if let Some(m) = display {
            self.assign(id, to.clone(), m.work);
            if let Some(&other) = others.first() {
                // The new tile splits the focused one.
                self.state.spaces.entry(to).or_default().focus = other
            }
        }
        self.state.clients.get_mut(&id).unwrap().moving = true;
        op
    }
    /// Returns the window to where the gesture started.
    fn revert_gesture(&mut self) {
        let Some(g) = self.release_gesture() else {
            return;
        };
        let Some(w) = self.state.clients.get(&g.id) else {
            return;
        };
        if let Some(tree) = g.tree {
            let key = w.key.clone();
            if let Some(area) = self.area(&key)
                && let Some(space) = self.state.spaces.get_mut(&key)
                && space.tree.matches(&tree)
            {
                space.tree = tree;
                self.relayout(&key, area)
            }
        } else if !self.stalled.contains(&g.id) {
            place(g.id, if w.tiled { self.frame(g.id) } else { g.start })
        }
    }
    pub fn cancel_gesture(&mut self) {
        if self.gesture.is_some()
            && let Some(p) = &self.pointer
        {
            p.cancel()
        }
        self.revert_gesture()
    }
    /// A layout command replaces what the pointer was doing.
    fn interrupt(&mut self) {
        if let Some(d) = &mut self.drag {
            d.start = None
        }
        self.cancel_gesture()
    }
    fn position(&mut self, targets: Vec<(usize, Rect)>, duration: u64) {
        let held = self.held();
        let mut motions = vec![];
        for (id, end) in targets {
            let start = bounds(id).1;
            let w = self.state.clients.get_mut(&id).unwrap();
            let goal = w.goal.get_or_insert_with(|| Goal::new(end));
            if goal.aim(end, start)
                && !self.stalled.contains(&id)
                && !self.reveals.contains_key(&id)
                && held != Some(id)
            {
                motions.push(Motion { id, start, end })
            }
        }
        if duration > 0
            && !motions.is_empty()
            && motions.len() == self.motions.len()
            && motions
                .iter()
                .all(|m| self.motions.iter().any(|n| n.id == m.id && n.end == m.end))
        {
            return;
        }
        self.cancel();
        self.duration = duration;
        if duration > 0 && !motions.is_empty() {
            self.motions = motions;
            self.start = Instant::now();
            unsafe {
                SetTimer(self.hwnd, 1, 15, None);
            }
            return;
        }
        for m in motions {
            place(m.id, m.end)
        }
        unsafe {
            SetTimer(self.hwnd, SETTLE, 100, None);
        }
    }
    /// Checks queued moves and reveals after clients had time to process them.
    pub fn settle(&mut self) {
        if self.stopped() || !self.motions.is_empty() {
            return;
        }
        let mut again = false;
        let mut changed = false;
        for id in self.reveals.keys().copied().collect::<Vec<_>>() {
            if self.stalled.contains(&id) {
                continue;
            }
            if !owned(id) {
                self.reveals.remove(&id);
            } else if !responsive(id) {
                self.stall(id)
            } else if visible(id) {
                release(id);
                self.reveals.remove(&id);
                changed = true
            } else {
                let r = self.reveals.get_mut(&id).unwrap();
                if r.tries < 3 {
                    r.tries += 1;
                    r.hidden = true;
                    request_show(id);
                    again = true
                }
            }
        }
        let held = self.held();
        for m in self.displays.clone() {
            for id in self.state.members(&self.key(&m)) {
                if held == Some(id)
                    || self.stalled.contains(&id)
                    || self.reveals.contains_key(&id)
                    || !visible(id)
                {
                    continue;
                }
                let w = self.state.clients.get_mut(&id).unwrap();
                let Some(goal) = &mut w.goal else { continue };
                let now = bounds(id).1;
                let fixed = zoomed(id) || minimized(id);
                let done = if fixed {
                    locate(position(id), &self.displays).is_some_and(|d| d.id == m.id)
                } else {
                    now == goal.target
                };
                if !done && !responsive(id) {
                    self.stall(id);
                    continue;
                }
                let target = goal.target;
                match goal.check(done, now) {
                    Outcome::Retry if fixed => {
                        reach(id, m.work);
                        again = true
                    }
                    Outcome::Retry => {
                        place(id, target);
                        again = true
                    }
                    Outcome::Done | Outcome::Refused => {
                        w.moving = false;
                        if !w.tiled {
                            w.goal = None
                        }
                    }
                }
            }
        }
        if again {
            unsafe {
                SetTimer(self.hwnd, SETTLE, 100, None);
            }
        }
        if changed {
            self.refresh(Change::Event)
        }
    }
    pub fn tick(&mut self) {
        if self.motions.is_empty() {
            return;
        }
        let t = (self.start.elapsed().as_secs_f32() * 1000. / self.duration as f32).min(1.);
        let f = |a: i32, b: i32| b + ((a - b) as f32 * (1. - t).powi(3)).round() as i32;
        let positions: Vec<_> = self
            .motions
            .iter()
            .map(|m| {
                let a = m.start;
                let b = m.end;
                (
                    m.id,
                    Rect {
                        x: f(a.x, b.x),
                        y: f(a.y, b.y),
                        w: f(a.w, b.w),
                        h: f(a.h, b.h),
                    },
                )
            })
            .collect();
        for (id, r) in positions {
            place(id, r)
        }
        if t >= 1. {
            self.cancel();
            unsafe {
                SetTimer(self.hwnd, SETTLE, 100, None);
            }
        }
        self.draw()
    }
    pub fn draw(&mut self) {
        let id = foreground();
        let show = !self.stopped()
            && self.state.clients.get(&id).is_some_and(|w| {
                w.full.is_none()
                    && visible(id)
                    && cloaked(id) == Some(0)
                    && !minimized(id)
                    && !self.displays.iter().any(|m| fullscreen(id, m))
            });
        self.border
            .draw(if show { id } else { 0 }, &self.config.border)
    }
    fn workspaces(&self) -> Value {
        let mut out = vec![];
        for (i, m) in self.displays.iter().enumerate() {
            let n = if self.native() {
                self.desktops.len()
            } else {
                self.state.counts.get(&m.id).copied().unwrap_or(0)
            };
            for j in 1..=n {
                let id = if self.native() {
                    self.desktops[j - 1]
                } else {
                    j as u128
                };
                let count = self
                    .state
                    .clients
                    .values()
                    .filter(|w| w.key.0 == m.id && w.key.1 == id)
                    .count();
                out.push(json!({"monitor":i+1,"device":m.name,"display":m.id,"work":m.work,"id":format!("{id:x}"),"number":j,"label":j.to_string(),"active":self.state.active.get(&m.id)==Some(&id),"windows":count,"occupied":count>0}));
            }
        }
        json!(out)
    }

    fn select(&self, index: Option<usize>) -> Result<Monitor, String> {
        match index {
            Some(i) => self.displays.get(i.wrapping_sub(1)),
            None => self.monitor_of(foreground()),
        }
        .cloned()
        .ok_or("monitor unavailable".into())
    }
    fn usable(id: usize) -> bool {
        !minimized(id) && visible(id) && cloaked(id) == Some(0)
    }
    fn available(&self, key: &Key) -> Vec<usize> {
        let mut ids = self.state.members(key);
        ids.retain(|&id| Self::usable(id));
        ids
    }
    fn refocus(&mut self, key: &Key) {
        if let Some(id) = self.state.preferred(key, Self::usable) {
            focus(id);
        } else if !self.native() {
            // Otherwise Windows can activate another monitor, and the next command acts there.
            self.empty = Some(key.0.clone());
            focus(self.hwnd as _);
        }
    }
    fn switch(&mut self, m: &Monitor, n: usize, moving: bool, id: usize) -> Result<(), String> {
        self.cancel();
        self.cancel_gesture();
        self.drag = None;
        let follow = !moving || self.config.workspaces.follow_moved_window;
        if self.native() {
            if n > self.desktops.len() && !self.config.workspaces.create_on_demand {
                return Err("desktop does not exist".into());
            }
            while self.desktops.len() < n {
                self.desktops
                    .push(native(native(winvd::create_desktop())?.get_id())?.to_u128())
            }
            let d = guid(self.desktops[n - 1]);
            if moving {
                native(winvd::move_window_to_desktop(d, &wh(id)))?
            }
            if follow {
                native(winvd::switch_desktop(d))?
            }
        } else {
            let create = self.config.workspaces.create_on_demand;
            let key = self.state.target(&m.id, n, create)?;
            let old = self.key(m);
            if old == key {
                return Ok(());
            }
            if self.state.clients.get(&id).is_some_and(|w| w.key == old) {
                self.state.spaces.entry(old.clone()).or_default().focus = id;
            }
            if follow
                && !moving
                && let Some(next) = self.state.preferred(&key, |i| !minimized(i))
                && owned(next)
            {
                self.reveal(&[next]);
                if visible(next) {
                    focus(next);
                }
            }
            let mut hidden = vec![];
            for i in self.state.outgoing(&old, moving.then_some(id), follow) {
                if !visible(i) || cloaked(i) != Some(0) {
                    continue;
                }
                if self.conceal(i) {
                    hidden.push(i)
                } else if visible(i) {
                    self.reveal(&hidden);
                    self.refresh(Change::Instant);
                    return Err(format!("cannot hide window {i}"));
                }
            }
            if moving {
                self.state.migrate(id, key)
            }
            if follow {
                self.state.active.insert(m.id.clone(), n as u128);
            }
        }
        self.refresh(Change::Instant);
        if let Some(e) = &self.backend {
            return Err(e.clone());
        }
        if moving && follow {
            focus(id);
        } else {
            self.refocus(&self.key(m))
        }
        Ok(())
    }
    pub fn command(&mut self, s: &str, index: Option<usize>) -> Reply {
        if !valid(s) {
            return Err("invalid command or arguments".into());
        }
        let args: Vec<_> = s.split_whitespace().collect();
        let cmd = args[0];
        let arg = args.get(1).copied().unwrap_or("");
        match cmd {
            "quit" => {
                self.quitting = true;
                return match self.shutdown() {
                    hidden if hidden.is_empty() => Ok(json!(true)),
                    hidden => Err(format!("stopped with {}", summary(&hidden))),
                };
            }
            "reload" => return self.reload(true),
            "status" | "doctor" => {
                return Ok(json!({
                    "mode": self.config.workspaces.mode,
                    "pause": self.pause,
                    "suspended": self.stopped(),
                    "hotkeyConflicts": self.conflicts,
                    "resumeShortcut": self.keys.values().any(Task::resumes),
                    "shortcutError": *self.failure.lock().unwrap(),
                    "gestures": self.pointer.as_ref().map_or("off", Pointer::status),
                    "error": self.error,
                    "backendError": self.backend,
                    "tray": self.config.show_tray_icon,
                    "clients": self.state.clients.len(),
                    "stalled": self.stalled,
                    "unresolved": self.unresolved()
                }));
            }
            "workspaces" | "subscribe" => return Ok(self.workspaces()),
            "monitors" => return Ok(json!(self.displays)),
            "clients" => {
                let clients: Vec<_> = self
                    .state
                    .clients
                    .iter()
                    .map(|(&id, w)| {
                        json!({
                            "id": id, "pid": w.pid, "monitor": self.device(&w.key.0),
                            "workspace": format!("{:x}", w.key.1),
                            "floating": w.float, "fullscreen": w.full.is_some(),
                            "hidden": owned(id), "bounds": bounds(id).1, "focused": foreground()==id
                        })
                    })
                    .collect();
                return Ok(json!(clients));
            }
            "pause" | "resume" | "game-mode" => {
                if cmd == "game-mode" {
                    match arg {
                        "on" => self.pause.manual = true,
                        "off" => self.pause.manual = false,
                        "toggle" => self.pause.manual = !self.pause.manual,
                        _ => return Ok(json!(self.pause)),
                    }
                } else {
                    self.pause.paused = cmd == "pause";
                }
                self.refresh(Change::Instant);
                self.register();
                return Ok(json!(self.pause));
            }
            _ => {}
        }
        if self.stopped() {
            return Err("management suspended".into());
        }
        if self.native() && index.is_some() && matches!(cmd, "workspace" | "movetoworkspace") {
            return Err("native workspaces are global".into());
        }
        let m = self.select(index)?;
        let key = self.key(&m);
        let id = foreground();
        if cmd == "workspace" && arg == "create" {
            if self.native() {
                if self.desktops.len() >= LIMIT {
                    return Err("desktop limit".into());
                }
                native(winvd::create_desktop())?;
            } else {
                self.state.create(&m.id)?
            }
            self.refresh(Change::Instant);
            return Ok(self.workspaces());
        }
        if cmd == "workspace" && arg == "remove" {
            let n = args[2].parse::<usize>().unwrap();
            if self.native() {
                let d = *self.desktops.get(n - 1).ok_or("unknown desktop")?;
                let dest = *self
                    .desktops
                    .iter()
                    .find(|&&other| other != d)
                    .ok_or("last desktop")?;
                native(winvd::remove_desktop(guid(d), guid(dest)))?;
            } else {
                self.state.remove(&m.id, n)?
            }
            self.refresh(Change::Instant);
            return Ok(self.workspaces());
        }
        if cmd == "workspace" {
            self.switch(&m, arg.parse().unwrap(), false, id)?;
            return Ok(json!(true));
        }
        let ids = self.available(&key);
        if matches!(cmd, "focusnext" | "focusprev") {
            let next = cycle(&ids, id, cmd == "focusnext").ok_or("empty workspace")?;
            return activate(next);
        }
        if cmd == "movefocus" {
            // An empty workspace has no focused client. Start from its display.
            let from = if ids.is_empty() {
                m.work
            } else if ids.contains(&id) {
                self.frame(id)
            } else {
                return Err("no focused client on this monitor".into());
            };
            let windows = |m: &Monitor| {
                let ids = self.available(&self.key(m)).into_iter();
                ids.map(|id| (id, self.frame(id))).collect()
            };
            let cross = self.config.focus.cross_monitor;
            let next = directional(from, arg, &m, &self.displays, cross, windows);
            return activate(next.ok_or("no neighbor")?);
        }
        if cmd == "focusmonitor" || cmd == "movetomonitor" {
            let dest = self
                .displays
                .iter()
                .filter_map(|other| m.full.distance(other.full, arg).map(|d| (d, other)))
                .min_by_key(|p| p.0)
                .ok_or("no adjacent monitor")?
                .1;
            let target = self.key(dest);
            if cmd == "focusmonitor" {
                self.refocus(&target);
                return Ok(json!(true));
            }
            if !ids.contains(&id) {
                return Err("no focused client".into());
            }
            if zoomed(id) || self.state.clients[&id].full.is_some() {
                return Err("restore the window before moving monitors".into());
            }
            let to = dest.work;
            self.interrupt();
            let now = bounds(id).1;
            let r = Rect {
                x: now.x - m.work.x + to.x,
                y: now.y - m.work.y + to.y,
                ..now
            }
            .clamp(to);
            self.assign(id, target, to);
            let w = self.state.clients.get_mut(&id).unwrap();
            w.moving = true;
            w.goal = Some(Goal::new(r));
            self.refresh(Change::Op(Op::Move));
            return Ok(json!(true));
        }
        if !ids.contains(&id) {
            return Err("no focused client on this monitor".into());
        }
        if cmd == "closewindow" {
            if process(id).is_none_or(|(pid, _)| pid != self.state.clients[&id].pid) {
                return Err("no access to the focused window".into());
            }
            // The tile stays until the window is gone, so a canceled prompt changes nothing.
            return close(id).map(|_| json!(true));
        }
        self.interrupt();
        let mut change = Change::Event;
        let area = m.work.inset(self.config.layout.outer_gap);
        let gap = self.config.layout.inner_gap;
        match cmd {
            "movetoworkspace" => {
                self.switch(&m, arg.parse().unwrap(), true, id)?;
                return Ok(json!(true));
            }
            "togglefloating" => {
                let w = self.state.clients.get_mut(&id).unwrap();
                if w.full.is_some() {
                    return Err("leave fullscreen before changing the floating state".into());
                }
                w.float = !w.float;
                w.goal = None;
                if w.float {
                    place(id, w.original)
                } else if !zoomed(id) {
                    w.original = bounds(id).1
                }
                change = Change::Op(Op::Float)
            }
            "fullscreen" => {
                let w = self.state.clients.get_mut(&id).unwrap();
                if let Some(r) = w.full.take() {
                    place(id, r);
                    // Moves are queued. The next refresh must not see the old fullscreen bounds.
                    let start = Instant::now();
                    while bounds(id).1 == m.full && start.elapsed() < REVEAL {
                        std::thread::yield_now()
                    }
                } else {
                    w.full = Some(bounds(id).1);
                    place(id, m.full)
                }
            }
            "togglesplit" => {
                let space = self
                    .state
                    .spaces
                    .get_mut(&key)
                    .ok_or("inactive workspace")?;
                if !space.tree.toggle(id) {
                    return Err("no matching split".into());
                }
            }
            "resizewindow" => {
                let delta = args[2].parse().unwrap();
                let w = &self.state.clients[&id];
                if w.tiled {
                    let l = &self.config.layout;
                    self.state.resize_tile(id, area, l, arg, delta)?
                } else if w.full.is_some() || w.maximal || zoomed(id) {
                    return Err("restore the window before resizing it".into());
                } else {
                    return self.resize_float(id, arg, delta, m.work);
                }
                change = Change::Op(Op::Resize)
            }
            "movewindow" | "swapwindow" => {
                if !self.state.clients[&id].tiled {
                    return Err("focused window is not tiled".into());
                }
                let tiles = ids.into_iter().filter(|i| self.state.clients[i].tiled);
                let tiles: Vec<_> = tiles.map(|i| (i, self.frame(i))).collect();
                let other = nearest(self.frame(id), arg, tiles).ok_or("no neighbor")?;
                let t = &mut self.state.spaces.get_mut(&key).unwrap().tree;
                change = Change::Op(if cmd == "swapwindow" {
                    t.swap(id, other);
                    Op::Swap
                } else {
                    let ratio = self.config.layout.default_split_ratio;
                    t.shift(id, other, arg, area, ratio, gap);
                    Op::Move
                })
            }
            _ => return Err("unsupported command".into()),
        }
        self.refresh(change);
        Ok(json!(true))
    }
    fn resize_float(&mut self, id: usize, side: &str, delta: i32, work: Rect) -> Reply {
        if self.stalled.contains(&id) {
            return Err("window does not respond".into());
        }
        let Some(size) = minimum(id) else {
            self.stall(id);
            return Err("window does not respond".into());
        };
        let w = self.state.clients.get_mut(&id).unwrap();
        // A held key can repeat before the window handled the previous size.
        let now = w.goal.as_ref().map_or_else(|| bounds(id).1, |g| g.target);
        let next = now.adjust(side, delta, size, work);
        if next == now {
            return Err("size limit reached".into());
        }
        w.goal = Some(Goal::new(next));
        place(id, next);
        unsafe {
            SetTimer(self.hwnd, SETTLE, 100, None);
        }
        Ok(json!(true))
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.cancel();
        self.revert_gesture();
        self.pointer = None;
        for id in self.keys.keys() {
            unsafe {
                UnregisterHotKey(self.hwnd, *id);
            }
        }
        if self.config.show_tray_icon {
            tray(self.hwnd, false);
        }
        // A quit command has already restored them.
        if !self.quitting {
            self.shutdown();
        }
    }
}
