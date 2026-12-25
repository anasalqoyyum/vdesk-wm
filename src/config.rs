use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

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
    ($name:ident { $($key:ident: $ty:ty = $value:expr),* $(,)? }) => {
        #[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
        #[serde(default, rename_all = "camelCase", deny_unknown_fields)]
        pub struct $name {
            $(pub $key: $ty),*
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
    easing: String = "easeOutCubic".into()
});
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
    game_mode: Games = Games::default(),
    window_rules: Vec<Rule> = vec![],
    workspace_shortcuts: bool = true,
    keybindings: BTreeMap<String, String> = default_keys()
});
fn default_keys() -> BTreeMap<String, String> {
    [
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
    .map(|(a, b)| (a.into(), b.into()))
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
            || self.animations.duration_ms > 2000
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
        if !self.keybindings.values().any(|s| s == "game-mode toggle") {
            return Err("bind game-mode toggle to a resume shortcut".into());
        }
        Ok(())
    }
    pub fn keys(&self) -> BTreeMap<String, String> {
        let mut keys = self.keybindings.clone();
        if self.workspace_shortcuts {
            for i in 1..=9 {
                keys.entry(format!("Alt+{i}"))
                    .or_insert(format!("workspace {i}"));
                keys.entry(format!("Alt+Shift+{i}"))
                    .or_insert(format!("movetoworkspace {i}"));
            }
        }
        keys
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
    assert_eq!(c.keys()["Alt+Shift+9"], "movetoworkspace 9");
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
