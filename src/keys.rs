use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;

/// A physical key with its modifiers, whatever name the configuration uses for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Shortcut {
    pub mods: u32,
    pub key: u32,
}
impl Shortcut {
    /// Registration ID. A `WM_HOTKEY` still queued from an older configuration can only reach the
    /// same keys.
    pub fn id(self) -> i32 {
        (self.mods << 8 | self.key) as i32
    }
}
pub fn modifiers<'a>(names: impl IntoIterator<Item = &'a str>) -> Result<u32, String> {
    names.into_iter().try_fold(0, |mods, name| {
        Ok(mods
            | match name.to_ascii_lowercase().as_str() {
                "alt" => MOD_ALT,
                "ctrl" => MOD_CONTROL,
                "shift" => MOD_SHIFT,
                "win" => MOD_WIN,
                _ => return Err(format!("invalid modifier {name}")),
            })
    })
}
pub fn shortcut(s: &str) -> Result<Shortcut, String> {
    let (prefix, name) = match s.strip_suffix("++") {
        Some(prefix) => (Some(prefix), "+"),
        None => s.rsplit_once('+').map_or((None, s), |(p, k)| (Some(p), k)),
    };
    let mods = modifiers(prefix.into_iter().flat_map(|p| p.split('+')))?;
    let key = match name.to_ascii_uppercase().as_str() {
        "LEFT" => VK_LEFT,
        "RIGHT" => VK_RIGHT,
        "UP" => VK_UP,
        "DOWN" => VK_DOWN,
        "SPACE" => VK_SPACE,
        "ENTER" => VK_RETURN,
        "EQUAL" | "=" => VK_OEM_PLUS,
        "MINUS" | "-" => VK_OEM_MINUS,
        "LEFTBRACKET" | "[" => VK_OEM_4,
        "RIGHTBRACKET" | "]" => VK_OEM_6,
        "SEMICOLON" | ";" => VK_OEM_1,
        "+" | "PLUS" | "_" | "{" | "}" | ":" => {
            return Err(format!(
                "write {name} as Shift and the unshifted key, such as Shift+="
            ));
        }
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => k.as_bytes()[0].into(),
        k => k
            .strip_prefix('F')
            .and_then(|n| n.parse::<u16>().ok())
            .filter(|n| (1..=24).contains(n))
            .map(|n| VK_F1 + n - 1)
            .ok_or(format!("invalid key {name}"))?,
    };
    Ok(Shortcut {
        mods,
        key: key.into(),
    })
}

#[test]
fn punctuation_names_are_aliases_of_one_key() {
    for (name, symbol, key) in [
        ("Equal", "=", VK_OEM_PLUS),
        ("Minus", "-", VK_OEM_MINUS),
        ("LeftBracket", "[", VK_OEM_4),
        ("RightBracket", "]", VK_OEM_6),
        ("Semicolon", ";", VK_OEM_1),
    ] {
        let plain = shortcut(&format!("Alt+{symbol}")).unwrap();
        assert_eq!((plain.mods, plain.key), (MOD_ALT, key.into()));
        assert_eq!(shortcut(&format!("alt+{name}")), Ok(plain));
        let shifted = shortcut(&format!("Shift+Alt+{symbol}")).unwrap();
        assert_eq!(shifted.mods, MOD_ALT | MOD_SHIFT);
        assert_eq!(shortcut(&format!("Alt+Shift+{name}")), Ok(shifted));
        assert_ne!(plain.id(), shifted.id());
    }
}
#[test]
fn shifted_symbols_and_unknown_names_are_rejected() {
    for s in ["Alt++", "Alt+Plus", "Alt+_", "Alt+{", "Alt+}", "Alt+:"] {
        assert!(shortcut(s).unwrap_err().contains("Shift"), "{s}")
    }
    for s in [
        "", "+", "Alt+", "Alt+F0", "Alt+F25", "Alt+Fx", "Meta+A", "Alt+é", "Alt++A",
    ] {
        assert!(shortcut(s).is_err(), "{s}")
    }
    assert_eq!(shortcut("F24").unwrap().key, u32::from(VK_F24));
    assert_eq!(shortcut("Alt+f").unwrap().key, 'F' as u32);
}
