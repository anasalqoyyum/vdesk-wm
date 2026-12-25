use crate::platform::*;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::mpsc::SyncSender,
    time::Instant,
};
use vdesk_wm::{config::*, ipc::*, layout::*, visibility::*};
use windows_sys::Win32::{
    Foundation::*,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

type Key = (String, u128);
#[derive(Default)]
struct Space {
    tree: Tree,
    focus: usize,
}
struct Client {
    pid: u32,
    key: Key,
    rule: Action,
    float: bool,
    original: Rect,
    full: Option<Rect>,
    tiled: bool,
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
    spaces: HashMap<Key, Space>,
    active: HashMap<String, u128>,
    counts: HashMap<String, usize>,
    desktops: Vec<u128>,
    clients: HashMap<usize, Client>,
    keys: HashMap<i32, String>,
    conflicts: Vec<String>,
    border: BorderWindow,
    motions: Vec<Motion>,
    start: Instant,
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
impl Manager {
    pub fn new(hwnd: HWND, c: Config) -> Result<Self, String> {
        let mut m = Self {
            hwnd,
            config: c.clone(),
            pause: Pause::default(),
            startup: true,
            displays: vec![],
            spaces: HashMap::new(),
            active: HashMap::new(),
            counts: HashMap::new(),
            desktops: vec![],
            clients: HashMap::new(),
            keys: HashMap::new(),
            conflicts: vec![],
            border: BorderWindow::new(),
            motions: vec![],
            start: Instant::now(),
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
        let mut seen = HashSet::new();
        for (key, cmd) in c.keys() {
            if !valid(&cmd) || !seen.insert(hotkey(&key)?) {
                return Err(format!("invalid or duplicate binding {key} = {cmd}"));
            }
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
            for (name, n) in &mut self.counts {
                *n = c.workspaces.count.max(self.active[name] as usize).max(
                    self.clients
                        .values()
                        .filter(|w| w.key.0 == *name)
                        .map(|w| w.key.1 as usize)
                        .max()
                        .unwrap_or(1),
                )
            }
        }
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
        self.refresh(false);
        Ok(json!(true))
    }
    fn register(&mut self) {
        unsafe {
            for (id, _) in self.keys.drain() {
                UnregisterHotKey(self.hwnd, id);
            }
            self.conflicts.clear();
            for (i, (key, cmd)) in self.config.keys().into_iter().enumerate() {
                if self.stopped() && cmd != "game-mode toggle" {
                    continue;
                }
                let (mods, vk) = hotkey(&key).unwrap();
                let n = i as i32 + 1;
                if RegisterHotKey(self.hwnd, n, mods, vk) == 0 {
                    self.conflicts.push(key);
                } else {
                    self.keys.insert(n, cmd);
                }
            }
        }
    }
    pub fn shortcut(&mut self, n: i32) {
        if let Some(s) = self.keys.get(&n).cloned()
            && let Err(e) = self.command(&s, None)
        {
            self.error = Some(e)
        }
    }
    fn key(&self, m: &Monitor) -> Key {
        (m.name.clone(), self.active[&m.name])
    }
    fn detach(&mut self, id: usize) {
        if let Some(w) = self.clients.remove(&id)
            && let Some(s) = self.spaces.get_mut(&w.key)
        {
            s.tree.remove(id);
            if s.focus == id {
                s.focus = 0
            }
        }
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
            let n = self.active.entry(m.name.clone()).or_insert(current);
            if native_mode {
                *n = current
            }
            self.counts
                .entry(m.name.clone())
                .or_insert(self.config.workspaces.count);
        }
        let ids = windows();
        for id in self.clients.keys().copied().collect::<Vec<_>>() {
            let w = &self.clients[&id];
            if !ids.contains(&id)
                || (!visible(id) && !owned(id))
                || process(id).is_none_or(|(p, _)| p != w.pid)
            {
                if owned(id) {
                    restore(id);
                }
                self.detach(id);
                continue;
            }
            if !self.displays.iter().any(|m| m.name == w.key.0) {
                if owned(id) {
                    restore(id);
                }
                self.detach(id);
                continue;
            }
            if native_mode {
                let desk =
                    native(native(winvd::get_desktop_by_window(wh(id)))?.get_id())?.to_u128();
                if desk != w.key.1 {
                    self.migrate(id, (w.key.0.clone(), desk));
                }
            }
        }
        for id in ids {
            if owned(id) {
                if let Some(w) = self.clients.get(&id)
                    && self.active[&w.key.0] != w.key.1
                {
                    if visible(id) && cloaked(id) == Some(0) && !hide(id) {
                        return Err("inactive window became visible".into());
                    }
                    continue;
                }
                if !restore(id) {
                    return Err("window restoration pending".into());
                }
            }
            if cloaked(id) != Some(0) {
                continue;
            }
            let Some((pid, rule)) = inspect(id, &self.config) else {
                self.detach(id);
                continue;
            };
            if native_mode
                && native(native(winvd::get_desktop_by_window(wh(id)))?.get_id())?.to_u128()
                    != current
            {
                continue;
            }
            let Some(m) = self.displays.iter().find(|m| m.handle == monitor(id)) else {
                continue;
            };
            let key = self.key(m);
            if let Some(w) = self.clients.get(&id)
                && w.key != key
            {
                if !native_mode && w.key.0 == key.0 {
                    if !hide(id) {
                        return Err("failed to hide inactive client".into());
                    }
                    continue;
                }
                self.detach(id)
            }
            let w = self.clients.entry(id).or_insert_with(|| Client {
                pid,
                key,
                rule,
                float: rule == Action::Float,
                original: bounds(id).1,
                full: None,
                tiled: false,
            });
            if rule != w.rule {
                w.rule = rule;
                w.float = rule == Action::Float
            }
        }
        Ok(())
    }
    pub fn refresh(&mut self, animate: bool) {
        let old = self.stopped();
        self.displays = monitors();
        let fg = foreground();
        let game_cfg = &self.config.game_mode;
        self.pause.automatic = game_cfg.auto_detect
            && (process(fg).is_some_and(|(_, path)| game(&self.config, &path))
                || game_cfg.detect_fullscreen
                    && self.clients.get(&fg).is_none_or(|w| w.full.is_none())
                    && self.displays.iter().any(|m| fullscreen(fg, m))
                    && inspect(fg, &self.config).is_some());
        let active = self.active.clone();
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
            self.cancel();
            self.border.draw(0, &self.config.border);
            return;
        }
        let startup = std::mem::take(&mut self.startup);
        if startup {
            let mut restoring = false;
            for (&id, w) in &self.clients {
                if !w.float && !minimized(id) && zoomed(id) && visible(id) && cloaked(id) == Some(0)
                {
                    restoring |= unsafe { ShowWindowAsync(id as _, SW_SHOWNOACTIVATE) != 0 };
                }
            }
            if restoring {
                // A restore can emit only location events. Recheck once after the window processes it.
                unsafe {
                    SetTimer(self.hwnd, 5, 150, None);
                }
                return;
            }
        }
        let instant = startup || !animate || old || active != self.active;
        let mut targets = vec![];
        let mut focus_targets = vec![];
        for m in &self.displays {
            let key = self.key(m);
            let space = self.spaces.entry(key.clone()).or_default();
            let l = &self.config.layout;
            let area = m.work.inset(l.outer_gap);
            let mut ids: Vec<_> = self
                .clients
                .iter()
                .filter(|(_, w)| w.key == key)
                .map(|(&id, _)| id)
                .collect();
            ids.sort();
            for id in ids {
                let w = self.clients.get_mut(&id).unwrap();
                let tiled = !w.float
                    && w.full.is_none()
                    && !minimized(id)
                    && !zoomed(id)
                    && visible(id)
                    && cloaked(id) == Some(0)
                    && !fullscreen(id, m);
                if tiled && !w.tiled {
                    space
                        .tree
                        .insert(id, space.focus, area, l.default_split_ratio, l.inner_gap)
                }
                if !tiled && w.tiled {
                    space.tree.remove(id)
                }
                w.tiled = tiled;
            }
            if active
                .get(&m.name)
                .is_some_and(|previous| *previous != key.1)
                && space.focus != 0
                && monitor(fg) == m.handle
            {
                focus_targets.push(space.focus);
            } else if self.clients.get(&fg).is_some_and(|w| w.key == key) {
                space.focus = fg
            }
            loop {
                let tiles = space.tree.arrange(area, l.inner_gap, l.preserve_split);
                if let Some(&(id, _)) = tiles.iter().find(|(id, r)| !fits(*id, *r)) {
                    let w = self.clients.get_mut(&id).unwrap();
                    w.float = true;
                    w.tiled = false;
                    space.tree.remove(id);
                    continue;
                }
                targets.extend(tiles);
                break;
            }
        }
        self.position(targets, !instant);
        for id in focus_targets {
            if self.clients.contains_key(&id)
                && visible(id)
                && !minimized(id)
                && cloaked(id) == Some(0)
            {
                focus(id)
            }
        }
        self.draw();
        let data = self.workspaces();
        if data != self.last {
            self.listeners
                .retain(|tx| tx.try_send(Ok(data.clone())).is_ok());
            self.last = data
        }
    }
    fn cancel(&mut self) {
        unsafe {
            KillTimer(self.hwnd, 1);
        }
        self.motions.clear()
    }
    fn position(&mut self, targets: Vec<(usize, Rect)>, animate: bool) {
        let a = &self.config.animations;
        if !animate || !a.enabled || a.duration_ms == 0 {
            self.cancel();
            place(&targets);
            return;
        }
        let motions: Vec<_> = targets
            .into_iter()
            .filter_map(|(id, end)| {
                let start = bounds(id).1;
                (start != end).then_some(Motion { id, start, end })
            })
            .collect();
        if !motions.is_empty()
            && motions.len() == self.motions.len()
            && motions
                .iter()
                .all(|m| self.motions.iter().any(|n| n.id == m.id && n.end == m.end))
        {
            return;
        }
        self.cancel();
        if motions.is_empty() {
            return;
        }
        self.motions = motions;
        self.start = Instant::now();
        unsafe {
            SetTimer(self.hwnd, 1, 15, None);
        }
    }
    pub fn tick(&mut self) {
        if self.motions.is_empty() {
            return;
        }
        let t = (self.start.elapsed().as_secs_f32() * 1000.
            / self.config.animations.duration_ms as f32)
            .min(1.);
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
        place(&positions);
        if t >= 1. {
            self.cancel()
        }
        self.draw()
    }
    pub fn draw(&self) {
        let id = foreground();
        let show = !self.stopped()
            && self.clients.get(&id).is_some_and(|w| {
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
                self.counts.get(&m.name).copied().unwrap_or(0)
            };
            for j in 1..=n {
                let id = if self.native() {
                    self.desktops[j - 1]
                } else {
                    j as u128
                };
                let count = self
                    .clients
                    .values()
                    .filter(|w| w.key.0 == m.name && w.key.1 == id)
                    .count();
                out.push(json!({"monitor":i+1,"device":m.name,"work":m.work,"id":format!("{id:x}"),"number":j,"label":j.to_string(),"active":self.active.get(&m.name)==Some(&id),"windows":count,"occupied":count>0}));
            }
        }
        json!(out)
    }

    fn select(&self, index: Option<usize>) -> Result<Monitor, String> {
        let handle = monitor(foreground());
        match index {
            Some(i) => self.displays.get(i.wrapping_sub(1)),
            None => self.displays.iter().find(|m| m.handle == handle),
        }
        .cloned()
        .ok_or("monitor unavailable".into())
    }
    fn available(&self, key: &Key) -> Vec<usize> {
        let mut ids: Vec<_> = self
            .clients
            .iter()
            .filter(|(id, w)| {
                &w.key == key && !minimized(**id) && visible(**id) && cloaked(**id) == Some(0)
            })
            .map(|(&id, _)| id)
            .collect();
        ids.sort();
        ids
    }
    fn refocus(&self, key: &Key) {
        let ids = self.available(key);
        if let Some(id) = self
            .spaces
            .get(key)
            .map(|s| s.focus)
            .filter(|id| ids.contains(id))
            .or_else(|| ids.first().copied())
        {
            focus(id)
        }
    }
    fn migrate(&mut self, id: usize, key: Key) {
        let w = self.clients.get_mut(&id).unwrap();
        if let Some(space) = self.spaces.get_mut(&w.key) {
            space.tree.remove(id);
            if space.focus == id {
                space.focus = 0
            }
        }
        w.key = key;
        w.tiled = false
    }
    fn switch(&mut self, m: &Monitor, n: usize, moving: bool, id: usize) -> Result<(), String> {
        self.cancel();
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
            let count = self.counts.get_mut(&m.name).ok_or("unknown monitor")?;
            if n > *count && !self.config.workspaces.create_on_demand {
                return Err("workspace does not exist".into());
            }
            *count = (*count).max(n);
            let old = self.key(m);
            let key = (m.name.clone(), n as u128);
            if old == key {
                return Ok(());
            }
            let mut hidden = vec![];
            if self.clients.get(&id).is_some_and(|w| w.key == old) {
                self.spaces.entry(old.clone()).or_default().focus = id;
            }
            if follow && !moving {
                let preferred = self.spaces.get(&key).map(|s| s.focus);
                let next = self
                    .clients
                    .iter()
                    .filter(|(i, w)| w.key == key && !minimized(**i))
                    .map(|(&i, _)| i)
                    .min_by_key(|i| (Some(*i) != preferred, *i));
                if let Some(next) = next
                    && owned(next)
                    && restore(next)
                {
                    focus(next);
                }
            }
            for (&i, w) in &self.clients {
                if w.key == old
                    && (if moving && i == id { !follow } else { follow })
                    && visible(i)
                    && cloaked(i) == Some(0)
                {
                    if process(i).is_none_or(|(pid, _)| pid != w.pid) || !hide(i) {
                        for j in hidden {
                            restore(j);
                        }
                        self.refresh(false);
                        return Err(format!("cannot hide window {i}"));
                    }
                    hidden.push(i)
                }
            }
            if moving {
                self.migrate(id, key.clone())
            }
            if follow {
                self.active.insert(m.name.clone(), n as u128);
            }
        }
        self.refresh(false);
        if let Some(e) = &self.backend {
            return Err(e.clone());
        }
        if moving && follow {
            focus(id)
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
                return Ok(json!(true));
            }
            "reload" => return self.reload(true),
            "status" | "doctor" => {
                return Ok(json!({
                    "mode": self.config.workspaces.mode,
                    "pause": self.pause,
                    "suspended": self.stopped(),
                    "hotkeyConflicts": self.conflicts,
                    "error": self.error,
                    "backendError": self.backend,
                    "tray": self.config.show_tray_icon,
                    "clients": self.clients.len()
                }));
            }
            "workspaces" | "subscribe" => return Ok(self.workspaces()),
            "monitors" => return Ok(json!(self.displays)),
            "clients" => {
                let clients: Vec<_> = self
                    .clients
                    .iter()
                    .map(|(&id, w)| {
                        json!({
                            "id": id, "pid": w.pid, "monitor": w.key.0,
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
                self.refresh(false);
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
                if self.desktops.len() >= 64 {
                    return Err("desktop limit".into());
                }
                native(winvd::create_desktop())?;
            } else {
                let count = self.counts.get_mut(&m.name).ok_or("unknown monitor")?;
                if *count >= 64 {
                    return Err("workspace limit".into());
                }
                *count += 1
            }
            self.refresh(false);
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
                if n <= 1
                    || n != self.counts[&m.name]
                    || key.1 == n as u128
                    || self
                        .clients
                        .values()
                        .any(|w| w.key == (m.name.clone(), n as u128))
                {
                    return Err("only the last empty inactive workspace can be removed".into());
                }
                *self.counts.get_mut(&m.name).unwrap() -= 1;
            }
            self.refresh(false);
            return Ok(self.workspaces());
        }
        if cmd == "workspace" {
            self.switch(&m, arg.parse().unwrap(), false, id)?;
            return Ok(json!(true));
        }
        let ids = self.available(&key);
        if matches!(cmd, "focusnext" | "focusprev") {
            if ids.is_empty() {
                return Err("empty workspace".into());
            }
            let i = ids.iter().position(|i| *i == id).map_or(0, |i| {
                if cmd == "focusnext" {
                    (i + 1) % ids.len()
                } else {
                    (i + ids.len() - 1) % ids.len()
                }
            });
            focus(ids[i]);
            return Ok(json!(true));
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
            if zoomed(id) || self.clients[&id].full.is_some() {
                return Err("restore the window before moving monitors".into());
            }
            let r = dest.work.inset(self.config.layout.outer_gap);
            self.clients.get_mut(&id).unwrap().original = r;
            place(&[(id, r)]);
            self.migrate(id, target);
            self.refresh(true);
            return Ok(json!(true));
        }
        if !ids.contains(&id) {
            return Err("no focused client on this monitor".into());
        }
        let area = m.work.inset(self.config.layout.outer_gap);
        let gap = self.config.layout.inner_gap;
        match cmd {
            "movetoworkspace" => {
                self.switch(&m, arg.parse().unwrap(), true, id)?;
                return Ok(json!(true));
            }
            "togglefloating" => {
                let w = self.clients.get_mut(&id).unwrap();
                w.float = !w.float;
                if w.float {
                    place(&[(id, w.original)])
                }
            }
            "fullscreen" => {
                let w = self.clients.get_mut(&id).unwrap();
                let r = w.full.take().unwrap_or_else(|| {
                    w.full = Some(bounds(id).1);
                    m.full
                });
                place(&[(id, r)])
            }
            "togglesplit" | "resizewindow" => {
                if !self
                    .spaces
                    .get_mut(&key)
                    .ok_or("inactive workspace")?
                    .tree
                    .change(
                        id,
                        area,
                        gap,
                        arg,
                        args.get(2).map_or(0, |s| s.parse().unwrap()),
                    )
                {
                    return Err("no matching split".into());
                }
            }
            "movefocus" | "movewindow" | "swapwindow" => {
                let r = bounds(id).1;
                let other = ids
                    .into_iter()
                    .filter(|i| cmd == "movefocus" || self.clients[i].tiled)
                    .filter_map(|i| r.distance(bounds(i).1, arg).map(|d| (d, i)))
                    .min()
                    .ok_or("no neighbor")?
                    .1;
                if cmd == "movefocus" {
                    focus(other);
                    return Ok(json!(true));
                }
                if !self.clients[&id].tiled {
                    return Err("focused window is floating".into());
                }
                let t = &mut self.spaces.get_mut(&key).unwrap().tree;
                if cmd == "swapwindow" {
                    t.swap(id, other)
                } else {
                    t.remove(id);
                    t.insert(id, other, area, self.config.layout.default_split_ratio, gap);
                    if matches!(arg, "left" | "up") {
                        t.swap(id, other)
                    }
                }
            }
            _ => return Err("unsupported command".into()),
        }
        self.refresh(true);
        Ok(json!(true))
    }
}
impl Drop for Manager {
    fn drop(&mut self) {
        self.cancel();
        for id in self.keys.keys() {
            unsafe {
                UnregisterHotKey(self.hwnd, *id);
            }
        }
        if self.config.show_tray_icon {
            tray(self.hwnd, false);
        }
        recover();
        for (&id, w) in &self.clients {
            if let Some(r) = w.full
                && process(id).is_some_and(|(p, _)| p == w.pid)
            {
                place(&[(id, r)])
            }
        }
    }
}
