use crate::{
    gesture::Button,
    ipc::valid,
    keys::{Shortcut, modifiers, shortcut},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    PerMonitor,
    Native,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Ignore,
    Float,
    Tile,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Rule {
    pub exe: Option<String>,
    pub path: Option<String>,
    pub class: Option<String>,
    pub title: Option<String>,
    pub action: Action,
}
impl Rule {
    pub fn matches(&self, path: &str, class: &str, title: &str) -> bool {
        let eq = |filter: &Option<String>, value: &str| {
            filter
                .as_ref()
                .is_none_or(|s| s.eq_ignore_ascii_case(value))
        };
        eq(&self.exe, path.rsplit('\\').next().unwrap_or(path))
            && eq(&self.path, path)
            && eq(&self.class, class)
            && eq(&self.title, title)
    }
}
macro_rules! config {
    ($name:ident { $($(#[$meta:meta])* $key:ident: $ty:ty = $value:expr),* $(,)? }) => {
        #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
        #[serde(default, rename_all = "camelCase", deny_unknown_fields)]
        pub struct $name {
            $($(#[$meta])* pub $key: $ty),*
        }
        impl Default for $name {
            fn default() -> Self {
                Self { $($key: $value),* }
            }
        }
    }
}
config!(Workspaces {
    mode: Mode = Mode::PerMonitor,
    count: usize = 9,
    create_on_demand: bool = true,
    follow_moved_window: bool = false
});
config!(Layout {
    r#type: String = "dwindle".into(),
    inner_gap: i32 = 6,
    outer_gap: i32 = 6,
    default_split_ratio: f32 = 0.5,
    preserve_split: bool = true
});
config!(Border {
    enabled: bool = true,
    width: i32 = 2,
    active_color: String = "#7AA2F7".into()
});
config!(Animations {
    enabled: bool = true,
    duration_ms: u64 = 120,
    easing: String = "easeOutCubic".into(),
    #[serde(skip_serializing_if = "Timing::inherits")]
    insert: Timing = Timing::default(),
    #[serde(skip_serializing_if = "Timing::inherits")]
    remove: Timing = Timing::default(),
    #[serde(skip_serializing_if = "Timing::inherits")]
    r#move: Timing = Timing::default(),
    #[serde(skip_serializing_if = "Timing::inherits")]
    swap: Timing = Timing::default(),
    #[serde(skip_serializing_if = "Timing::inherits")]
    resize: Timing = Timing::default(),
    #[serde(skip_serializing_if = "Timing::inherits")]
    float: Timing = Timing::default()
});
/// Overrides for one operation. Missing values come from the animation defaults.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Timing {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}
impl Timing {
    fn inherits(&self) -> bool {
        *self == Self::default()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Insert,
    Remove,
    Move,
    Swap,
    Resize,
    Float,
}
impl Animations {
    /// Milliseconds for one operation, or for any other layout change. Zero is instant.
    pub fn duration(&self, op: Option<Op>) -> u64 {
        let t = match op {
            Some(Op::Insert) => self.insert,
            Some(Op::Remove) => self.remove,
            Some(Op::Move) => self.r#move,
            Some(Op::Swap) => self.swap,
            Some(Op::Resize) => self.resize,
            Some(Op::Float) => self.float,
            None => Timing::default(),
        };
        if t.enabled.unwrap_or(self.enabled) {
            t.duration_ms.unwrap_or(self.duration_ms)
        } else {
            0
        }
    }
    /// `last` is the time of the previous layout change when the layout is still the same. Without
    /// a new operation, a late window then finishes the way that change started.
    pub fn transition(&self, op: Option<Op>, last: Option<u64>) -> u64 {
        match (op, last) {
            (None, Some(last)) => last,
            _ => self.duration(op),
        }
    }
    fn longest(&self) -> u64 {
        [
            self.insert,
            self.remove,
            self.r#move,
            self.swap,
            self.resize,
            self.float,
        ]
        .iter()
        .filter_map(|t| t.duration_ms)
        .fold(self.duration_ms, u64::max)
    }
}
config!(Focus {
    cross_monitor: bool = true
});
config!(Gestures {
    enabled: bool = true,
    modifier: String = "Alt".into(),
    move_button: Button = Button::Left,
    resize_button: Button = Button::Right
});
impl Gestures {
    pub fn modifiers(&self) -> Result<u32, String> {
        modifiers(self.modifier.split('+')).map_err(|e| format!("gestures: {e}"))
    }
}
config!(Games {
    auto_detect: bool = false,
    detect_fullscreen: bool = false,
    executables: Vec<String> = vec![]
});
config!(Config {
    launch_at_login: bool = false,
    show_tray_icon: bool = false,
    workspaces: Workspaces = Workspaces::default(),
    layout: Layout = Layout::default(),
    border: Border = Border::default(),
    animations: Animations = Animations::default(),
    focus: Focus = Focus::default(),
    gestures: Gestures = Gestures::default(),
    game_mode: Games = Games::default(),
    window_rules: Vec<Rule> = vec![],
    workspace_shortcuts: bool = true,
    keybindings: BTreeMap<String, Binding> = default_keys()
});
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(
    untagged,
    expecting = "a binding must be a command, {\"command\", \"repeat\"} or {\"launch\", \"args\"}"
)]
pub enum Binding {
    Command(String),
    Options(BindingOptions),
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct BindingOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repeat: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
}
#[derive(Clone, Debug, PartialEq)]
pub enum Task {
    Command(String),
    Launch { program: String, args: Vec<String> },
}
impl Task {
    /// Shortcuts that end a pause or Game Mode stay registered while management is suspended.
    pub fn resumes(&self) -> bool {
        matches!(self, Self::Command(s) if matches!(s.as_str(), "game-mode toggle" | "game-mode off" | "resume"))
    }
}
/// A validated binding.
#[derive(Clone, Debug, PartialEq)]
pub struct Hotkey {
    pub name: String,
    pub shortcut: Shortcut,
    pub repeat: bool,
    pub task: Task,
}
impl Binding {
    fn resolve(&self) -> Result<(Task, bool), String> {
        let o = match self {
            Self::Command(s) => &BindingOptions {
                command: Some(s.clone()),
                ..BindingOptions::default()
            },
            Self::Options(o) => o,
        };
        match (&o.command, &o.launch) {
            (Some(s), None) if o.args.is_none() => {
                if !valid(s) {
                    return Err(format!("invalid command {s}"));
                }
                let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
                let repeat = o.repeat.unwrap_or(s.starts_with("resizewindow "));
                Ok((Task::Command(s), repeat))
            }
            (None, Some(program)) if o.repeat.is_none() => {
                let args = o.args.clone().unwrap_or_default();
                let path = Path::new(program);
                let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
                if program.trim().is_empty()
                    || args.iter().chain([program]).any(|s| s.contains('\0'))
                {
                    return Err("launch needs a program without NUL characters".into());
                }
                // Windows runs batch files through cmd.exe, which parses the arguments again.
                if extension == "bat" || extension == "cmd" {
                    return Err(format!("cannot launch the batch file {program}"));
                }
                if !path.is_absolute() && path.components().count() != 1 {
                    return Err(format!(
                        "launch needs a file name or an absolute path, not {program}"
                    ));
                }
                Ok((
                    Task::Launch {
                        program: program.clone(),
                        args,
                    },
                    false,
                ))
            }
            _ => Err("use either command with repeat, or launch with args".into()),
        }
    }
}
fn default_keys() -> BTreeMap<String, Binding> {
    [
        ("Alt+Q", "closewindow"),
        ("Alt+=", "resizewindow width 50"),
        ("Alt+-", "resizewindow width -50"),
        ("Alt+Shift+=", "resizewindow height 50"),
        ("Alt+Shift+-", "resizewindow height -50"),
        ("Alt+Shift+P", "game-mode toggle"),
        ("Alt+F", "togglefloating"),
        ("Alt+Shift+J", "focusnext"),
        ("Alt+Shift+K", "focusprev"),
        ("Alt+H", "movefocus left"),
        ("Alt+J", "movefocus down"),
        ("Alt+K", "movefocus up"),
        ("Alt+L", "movefocus right"),
        ("Alt+Shift+Left", "swapwindow left"),
        ("Alt+Shift+Right", "swapwindow right"),
        ("Alt+Shift+Up", "swapwindow up"),
        ("Alt+Shift+Down", "swapwindow down"),
        ("Alt+Ctrl+Left", "focusmonitor left"),
        ("Alt+Ctrl+Right", "focusmonitor right"),
        ("Alt+Ctrl+Shift+Left", "movetomonitor left"),
        ("Alt+Ctrl+Shift+Right", "movetomonitor right"),
    ]
    .into_iter()
    .map(|(a, b)| (a.into(), Binding::Command(b.into())))
    .collect()
}
pub fn path() -> PathBuf {
    PathBuf::from(std::env::var_os("USERPROFILE").expect("USERPROFILE"))
        .join(".config/vdesk-wm/config.json")
}
impl Config {
    pub fn read() -> Result<Self, String> {
        let s = std::fs::read_to_string(path()).map_err(|e| e.to_string())?;
        let c: Self =
            serde_json::from_str(s.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
        c.validate()?;
        Ok(c)
    }
    pub fn validate(&self) -> Result<(), String> {
        let l = &self.layout;
        if !(1..=64).contains(&self.workspaces.count)
            || l.r#type != "dwindle"
            || !(0..=256).contains(&l.inner_gap)
            || !(0..=256).contains(&l.outer_gap)
            || !(0.05..=0.95).contains(&l.default_split_ratio)
            || self.animations.longest() > 2000
            || self.animations.easing != "easeOutCubic"
            || !(1..=16).contains(&self.border.width)
            || self.border.active_color.len() != 7
            || !self.border.active_color.starts_with('#')
            || !self.border.active_color[1..]
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err(
                "invalid workspace count, layout, animation or border configuration".into(),
            );
        }
        let g = &self.gestures;
        g.modifiers()?;
        if g.move_button == g.resize_button && g.move_button != Button::Disabled {
            return Err("gestures: move and resize need different buttons".into());
        }
        let toggle = Task::Command("game-mode toggle".into());
        if !self.hotkeys()?.iter().any(|h| h.task == toggle) {
            return Err("bind game-mode toggle to a resume shortcut".into());
        }
        Ok(())
    }
    /// Every binding, with the workspace shortcuts that no explicit binding replaces.
    pub fn hotkeys(&self) -> Result<Vec<Hotkey>, String> {
        let mut keys = vec![];
        let mut seen = HashSet::new();
        for (name, binding) in &self.keybindings {
            let shortcut = shortcut(name).map_err(|e| format!("binding {name}: {e}"))?;
            let (task, repeat) = binding
                .resolve()
                .map_err(|e| format!("binding {name}: {e}"))?;
            if !seen.insert(shortcut) {
                return Err(format!("binding {name} repeats another binding"));
            }
            keys.push(Hotkey {
                name: name.clone(),
                shortcut,
                repeat,
                task,
            })
        }
        if self.workspace_shortcuts {
            for (prefix, command) in [("Alt", "workspace"), ("Alt+Shift", "movetoworkspace")] {
                for i in 1..=9 {
                    let name = format!("{prefix}+{i}");
                    let shortcut = shortcut(&name)?;
                    if seen.insert(shortcut) {
                        keys.push(Hotkey {
                            name,
                            shortcut,
                            repeat: false,
                            task: Task::Command(format!("{command} {i}")),
                        })
                    }
                }
            }
        }
        Ok(keys)
    }
    pub fn rule(&self, path: &str, class: &str, title: &str) -> Action {
        self.window_rules
            .iter()
            .find(|r| r.matches(path, class, title))
            .map_or(Action::Tile, |r| r.action)
    }
}
#[derive(Default, Serialize)]
pub struct Pause {
    pub paused: bool,
    pub manual: bool,
    pub automatic: bool,
}
impl Pause {
    pub fn stopped(&self) -> bool {
        self.paused || self.manual || self.automatic
    }
}

#[test]
fn config_and_rules() {
    let mut c: Config = serde_json::from_str(
        r#"{"windowRules":[{"exe":"foo.exe","action":"float"},{"action":"ignore"}]}"#,
    )
    .unwrap();
    assert_eq!(c.rule(r"C:\FOO.exe", "", ""), Action::Float);
    assert_eq!(c.rule("bar", "", ""), Action::Ignore);
    assert!(c.validate().is_ok());
    assert_eq!(
        find(&c, "Alt+Shift+9").task,
        Task::Command("movetoworkspace 9".into())
    );
    c.workspaces.count = 0;
    assert!(c.validate().is_err());
}
#[test]
fn manual_survives_automatic_resume() {
    let mut p = Pause {
        manual: true,
        automatic: true,
        ..Pause::default()
    };
    p.automatic = false;
    assert!(p.stopped())
}

#[cfg(test)]
fn find(c: &Config, name: &str) -> Hotkey {
    let shortcut = shortcut(name).unwrap();
    let keys = c.hotkeys().unwrap();
    keys.into_iter().find(|h| h.shortcut == shortcut).unwrap()
}
#[cfg(test)]
fn parse(s: &str) -> Result<Config, String> {
    let c: Config = serde_json::from_str(s).map_err(|e| e.to_string())?;
    c.validate().map(|_| c)
}
#[test]
fn defaults_survive_a_round_trip() {
    let c = Config::default();
    let text = serde_json::to_string(&c).unwrap();
    assert_eq!(parse(&text), Ok(c.clone()));
    assert_eq!(parse("{}"), Ok(c));
    assert!(
        !text.contains("insert"),
        "unset overrides stay out of the file"
    );
}
#[test]
fn only_resizing_repeats_by_default() {
    let c = Config::default();
    for (key, command, repeat) in [
        ("Alt+Q", "closewindow", false),
        ("Alt+Equal", "resizewindow width 50", true),
        ("Alt+Minus", "resizewindow width -50", true),
        ("Alt+Shift+Equal", "resizewindow height 50", true),
        ("Alt+Shift+Minus", "resizewindow height -50", true),
        ("Alt+F", "togglefloating", false),
        ("Alt+Shift+P", "game-mode toggle", false),
        ("Alt+2", "workspace 2", false),
        ("Alt+H", "movefocus left", false),
    ] {
        let h = find(&c, key);
        assert_eq!((h.task, h.repeat), (Task::Command(command.into()), repeat))
    }
    let c = parse(
        r#"{"keybindings":{"Alt+P":"game-mode toggle",
            "Alt+[":{"command":"focusprev","repeat":true},
            "Alt+]":{"command":"resizewindow right 10","repeat":false}}}"#,
    )
    .unwrap();
    assert!(find(&c, "Alt+[").repeat && !find(&c, "Alt+]").repeat);
}
#[test]
fn bindings_reject_duplicates_and_mixed_forms() {
    let check = |body: &str| {
        parse(&format!(
            r#"{{"keybindings":{{"Alt+P":"game-mode toggle",{body}}}}}"#
        ))
    };
    assert!(check(r#""Alt+=":"focusnext""#).is_ok());
    for body in [
        r#""Alt+=":"focusnext","Alt+Equal":"focusprev""#,
        r#""Alt+Shift+;":"focusnext","shift+alt+Semicolon":"focusprev""#,
        r#""Alt++":"focusnext""#,
        r#""Alt+A":"explode""#,
        r#""Alt+A":"wt.exe""#,
        r#""Alt+A":{}"#,
        r#""Alt+A":{"command":"focusnext","launch":"wt.exe"}"#,
        r#""Alt+A":{"command":"focusnext","args":[]}"#,
        r#""Alt+A":{"launch":"wt.exe","repeat":true}"#,
        r#""Alt+A":{"launch":"wt.exe","shell":true}"#,
        r#""Alt+A":{"launch":""}"#,
        r#""Alt+A":{"launch":"run.BAT"}"#,
        r#""Alt+A":{"launch":"C:\\tools\\run.cmd"}"#,
        r#""Alt+A":{"launch":"tools\\run.exe"}"#,
        r#""Alt+A":{"launch":"wt.exe","args":["a\u0000b"]}"#,
    ] {
        assert!(check(body).is_err(), "{body}")
    }
    // An explicit binding replaces a workspace shortcut under any spelling.
    let c = check(r#""alt+1":"focusnext""#).unwrap();
    assert_eq!(find(&c, "Alt+1").task, Task::Command("focusnext".into()));
    assert!(parse(r#"{"keybindings":{"Alt+A":"focusnext"}}"#).is_err());
}
#[test]
fn launch_keeps_arguments_separate() {
    let c = parse(
        r#"{"keybindings":{"Alt+P":"game-mode toggle","Alt+Enter":
            {"launch":"C:\\Program Files\\Tér\\wt.exe","args":["-d","C:\\My Files","名 \"x\" & y"]}}}"#,
    )
    .unwrap();
    let h = find(&c, "Alt+Enter");
    assert!(!h.repeat && !h.task.resumes());
    assert_eq!(
        h.task,
        Task::Launch {
            program: "C:\\Program Files\\Tér\\wt.exe".into(),
            args: ["-d", "C:\\My Files", "名 \"x\" & y"]
                .map(String::from)
                .into()
        }
    );
    assert!(!valid("launch wt.exe") && !valid("wt.exe"));
}
#[test]
fn suspension_keeps_only_resume_shortcuts() {
    let c = parse(
        r#"{"keybindings":{"Alt+P":"game-mode toggle","Alt+R":"resume","Alt+O":"game-mode off",
            "Alt+S":"pause","Alt+Q":"closewindow","Alt+=":"resizewindow width 50",
            "Alt+Enter":{"launch":"wt.exe"}}}"#,
    )
    .unwrap();
    let kept: Vec<_> = c
        .hotkeys()
        .unwrap()
        .into_iter()
        .filter(|h| h.task.resumes())
        .map(|h| h.name)
        .collect();
    assert_eq!(kept, ["Alt+O", "Alt+P", "Alt+R"]);
}
#[test]
fn animation_overrides_inherit_missing_values() {
    let c = parse(
        r#"{"animations":{"durationMs":200,"resize":{"enabled":false},"swap":{"durationMs":80},
            "move":{"enabled":true}}}"#,
    )
    .unwrap();
    let a = &c.animations;
    for (op, ms) in [
        (None, 200),
        (Some(Op::Insert), 200),
        (Some(Op::Resize), 0),
        (Some(Op::Swap), 80),
        (Some(Op::Move), 200),
    ] {
        assert_eq!(a.duration(op), ms, "{op:?}")
    }
    // An unrelated event must not animate a window that lags behind an instant resize or switch.
    assert_eq!(a.transition(None, Some(0)), 0);
    assert_eq!(a.transition(None, Some(80)), 80);
    assert_eq!(a.transition(None, None), 200);
    assert_eq!(a.transition(Some(Op::Swap), Some(0)), 80);
    assert_eq!(a.transition(Some(Op::Resize), Some(80)), 0);
    let off = Animations {
        enabled: false,
        ..a.clone()
    };
    assert_eq!(off.duration(Some(Op::Move)), 200);
    assert_eq!(off.duration(Some(Op::Swap)), 0);
    assert!(parse(r#"{"animations":{"remove":{"durationMs":2001}}}"#).is_err());
    assert!(parse(r#"{"animations":{"remove":{"easing":"linear"}}}"#).is_err());
    assert!(parse(r#"{"animations":{"spin":{}}}"#).is_err());
}
#[test]
fn gesture_settings_are_checked() {
    let g = |s: &str| parse(&format!(r#"{{"gestures":{s}}}"#)).map(|c| c.gestures);
    let mods = |s| g(s).unwrap().modifiers().unwrap();
    assert_eq!(mods("{}"), modifiers(["alt"]).unwrap());
    assert_eq!(
        mods(r#"{"modifier":"Ctrl+Win"}"#),
        modifiers(["win", "ctrl"]).unwrap()
    );
    assert!(g(r#"{"moveButton":"none","resizeButton":"none"}"#).is_ok());
    assert!(g(r#"{"moveButton":"middle","resizeButton":"left"}"#).is_ok());
    for bad in [
        r#"{"modifier":""}"#,
        r#"{"modifier":"Hyper"}"#,
        r#"{"moveButton":"right"}"#,
        r#"{"moveButton":"x1"}"#,
    ] {
        assert!(g(bad).is_err(), "{bad}")
    }
}
