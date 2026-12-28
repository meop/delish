//! The window's keys: what each does, ghostty's defaults with Windows Terminal's where its make more sense, and what
//! the `[keys]` table in `gui.toml` changes. A key is `mod+mod+key`, as both terminals write them.

use std::collections::BTreeMap;

use gpui_kit::Keystroke;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    NewTab,
    NewPaneRight,
    NewPaneDown,
    LeavePane,
    NextTab,
    PreviousTab,
    /// the tab at this place, counted from 1
    Tab(u8),
    LastTab,
    Focus(Dir),
    Paste,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

/// every action by its name in `[keys]`, in the order the README lists them
pub fn named() -> Vec<(String, Action)> {
    let mut out: Vec<(String, Action)> = [
        ("new_tab", Action::NewTab),
        ("new_pane_right", Action::NewPaneRight),
        ("new_pane_down", Action::NewPaneDown),
        ("leave_pane", Action::LeavePane),
        ("next_tab", Action::NextTab),
        ("previous_tab", Action::PreviousTab),
    ]
    .into_iter()
    .map(|(n, a)| (n.to_string(), a))
    .collect();
    out.extend((1..=8).map(|i| (format!("tab_{i}"), Action::Tab(i))));
    out.push(("last_tab".into(), Action::LastTab));
    for (n, d) in [
        ("focus_left", Dir::Left),
        ("focus_right", Dir::Right),
        ("focus_up", Dir::Up),
        ("focus_down", Dir::Down),
    ] {
        out.push((n.into(), Action::Focus(d)));
    }
    out.push(("paste".into(), Action::Paste));
    out
}

/// a key as `gui.toml` writes it
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chord {
    ctrl: bool,
    shift: bool,
    alt: bool,
    cmd: bool,
    key: String,
}

/// `ctrl+shift+t`: modifiers `ctrl`, `shift`, `alt` (or `opt`) and `cmd` (or `super`), then one key; none of
/// them twice
pub fn chord(text: &str) -> Option<Chord> {
    let mut c = Chord {
        ctrl: false,
        shift: false,
        alt: false,
        cmd: false,
        key: String::new(),
    };
    let parts: Vec<&str> = text.trim().split('+').collect();
    let (key, mods) = parts.split_last()?;
    for m in mods {
        let flag = match m.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => &mut c.ctrl,
            "shift" => &mut c.shift,
            "alt" | "opt" | "option" => &mut c.alt,
            "cmd" | "super" | "command" => &mut c.cmd,
            _ => return None,
        };
        if *flag {
            return None;
        }
        *flag = true;
    }
    c.key = key_named(key)?;
    Some(c)
}

/// a key by the name gpui gives it; ghostty's and Windows Terminal's names for the same keys are taken too
fn key_named(name: &str) -> Option<String> {
    let n = name.to_ascii_lowercase();
    let k = match n.as_str() {
        "page_up" | "pgup" => "pageup",
        "page_down" | "pgdn" => "pagedown",
        "arrow_left" => "left",
        "arrow_right" => "right",
        "arrow_up" => "up",
        "arrow_down" => "down",
        "esc" => "escape",
        "plus" => "=",
        "minus" => "-",
        k if k.starts_with("digit_") => &k[6..],
        k => k,
    };
    (!k.is_empty()).then(|| k.to_string())
}

/// a symbol as typed with Shift, the key under it: gpui may give either
fn unshifted(key: &str) -> &str {
    match key {
        "{" => "[",
        "}" => "]",
        "+" => "=",
        "_" => "-",
        "!" => "1",
        "@" => "2",
        "#" => "3",
        "$" => "4",
        "%" => "5",
        "^" => "6",
        "&" => "7",
        "*" => "8",
        "(" => "9",
        ")" => "0",
        k => k,
    }
}

impl Chord {
    fn matches(&self, k: &Keystroke) -> bool {
        let m = &k.modifiers;
        // Ctrl+Alt that types a character is AltGr, as Windows and some Linux layouts report it: the text is the pane's
        if m.control && m.alt && k.key_char.as_deref().is_some_and(|c| !c.is_empty()) {
            return false;
        }
        m.control == self.ctrl
            && m.shift == self.shift
            && m.alt == self.alt
            && m.platform == self.cmd
            && unshifted(&k.key.to_ascii_lowercase()) == self.key
    }
}

/// each action's keys, by its name; on macOS ghostty's Mac keys and the Linux and Windows ones too, so the same
/// hands work on every machine
fn defaults(mac: bool) -> Vec<(&'static str, Vec<String>)> {
    let mut out: Vec<(&'static str, Vec<&str>)> = vec![
        ("new_tab", vec!["ctrl+shift+t"]),
        ("new_pane_right", vec!["ctrl+shift+o"]),
        ("new_pane_down", vec!["ctrl+shift+e"]),
        ("leave_pane", vec!["ctrl+shift+w"]),
        ("next_tab", vec!["ctrl+tab", "ctrl+pagedown"]),
        ("previous_tab", vec!["ctrl+shift+tab", "ctrl+pageup"]),
        ("paste", vec!["ctrl+shift+v", "shift+insert"]),
    ];
    if mac {
        for (name, keys) in [
            ("new_tab", vec!["cmd+t"]),
            ("new_pane_right", vec!["cmd+d"]),
            ("new_pane_down", vec!["cmd+shift+d"]),
            ("leave_pane", vec!["cmd+w"]),
            ("next_tab", vec!["cmd+shift+]"]),
            ("previous_tab", vec!["cmd+shift+["]),
            ("paste", vec!["cmd+v"]),
        ] {
            if let Some((_, k)) = out.iter_mut().find(|(n, _)| *n == name) {
                k.splice(0..0, keys);
            }
        }
    }
    let mut out: Vec<(&'static str, Vec<String>)> = out
        .into_iter()
        .map(|(n, k)| (n, k.into_iter().map(String::from).collect()))
        .collect();
    let with_mac = |pc: String, m: String| if mac { vec![m, pc] } else { vec![pc] };
    let names = [
        "tab_1", "tab_2", "tab_3", "tab_4", "tab_5", "tab_6", "tab_7", "tab_8",
    ];
    for (i, n) in names.iter().enumerate() {
        out.push((
            n,
            with_mac(format!("ctrl+alt+{}", i + 1), format!("cmd+{}", i + 1)),
        ));
    }
    out.push(("last_tab", with_mac("ctrl+alt+9".into(), "cmd+9".into())));
    for (n, k) in [
        ("focus_left", "left"),
        ("focus_right", "right"),
        ("focus_up", "up"),
        ("focus_down", "down"),
    ] {
        out.push((n, with_mac(format!("ctrl+alt+{k}"), format!("cmd+alt+{k}"))));
    }
    out
}

/// the keys in force: the defaults, each action `changed` names given its keys there instead (none turns it off)
#[derive(Clone, Debug, PartialEq)]
pub struct Keys(Vec<(Chord, Action)>);

impl Keys {
    pub fn new(changed: &BTreeMap<String, Vec<String>>, mac: bool) -> Keys {
        let actions = named();
        let mut out = Vec::new();
        for (name, keys) in defaults(mac) {
            let keys = changed.get(name).unwrap_or(&keys);
            let Some((_, a)) = actions.iter().find(|(n, _)| n == name) else {
                continue;
            };
            out.extend(keys.iter().filter_map(|k| chord(k)).map(|c| (c, *a)));
        }
        Keys(out)
    }

    pub fn action(&self, k: &Keystroke) -> Option<Action> {
        self.0.iter().find(|(c, _)| c.matches(k)).map(|(_, a)| *a)
    }
}

/// the `[keys]` table read: each action it names, with its keys, one or a list; an unknown name, a value of another
/// kind, or a key that does not read is let go
pub fn changed(table: Option<&toml::Value>) -> BTreeMap<String, Vec<String>> {
    let names = named();
    let mut out = BTreeMap::new();
    let Some(t) = table.and_then(|v| v.as_table()) else {
        return out;
    };
    for (name, v) in t {
        if !names.iter().any(|(n, _)| n == name) {
            continue;
        }
        let keys: Option<Vec<String>> = match v {
            toml::Value::String(s) if s.is_empty() => Some(Vec::new()),
            toml::Value::String(s) => Some(vec![s.clone()]),
            toml::Value::Array(a) => a.iter().map(|k| k.as_str().map(str::to_string)).collect(),
            _ => None,
        };
        if let Some(keys) = keys.filter(|ks| ks.iter().all(|k| chord(k).is_some())) {
            out.insert(name.clone(), keys);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Action, Dir, Keys, changed, chord, named};
    use gpui_kit::{Keystroke, Modifiers};
    use std::collections::BTreeMap;

    fn ks(key: &str, ctrl: bool, shift: bool, alt: bool, cmd: bool) -> Keystroke {
        Keystroke {
            modifiers: Modifiers {
                control: ctrl,
                shift,
                alt,
                platform: cmd,
                function: false,
            },
            key: key.into(),
            key_char: None,
        }
    }

    #[test]
    fn a_key_reads_as_ghostty_and_windows_terminal_write_it() {
        assert!(chord("ctrl+shift+t").is_some());
        assert_eq!(chord("ctrl+page_down"), chord("ctrl+pagedown"));
        assert_eq!(chord("super+alt+arrow_left"), chord("cmd+opt+left"));
        assert_eq!(chord("ctrl+alt+digit_1"), chord("ctrl+alt+1"));
        assert!(chord("ctrl+ctrl+t").is_none(), "a modifier twice");
        assert!(chord("hyper+t").is_none());
        assert!(chord("ctrl+").is_none());
    }

    #[test]
    fn the_defaults_are_ghosttys_with_windows_terminals_tab_numbers() {
        let k = Keys::new(&BTreeMap::new(), false);
        let at = |key, ctrl, shift, alt| k.action(&ks(key, ctrl, shift, alt, false));
        assert_eq!(at("t", true, true, false), Some(Action::NewTab));
        assert_eq!(at("o", true, true, false), Some(Action::NewPaneRight));
        assert_eq!(at("e", true, true, false), Some(Action::NewPaneDown));
        assert_eq!(at("w", true, true, false), Some(Action::LeavePane));
        assert_eq!(at("tab", true, false, false), Some(Action::NextTab));
        assert_eq!(at("tab", true, true, false), Some(Action::PreviousTab));
        assert_eq!(at("pageup", true, false, false), Some(Action::PreviousTab));
        assert_eq!(at("3", true, false, true), Some(Action::Tab(3)));
        assert_eq!(at("9", true, false, true), Some(Action::LastTab));
        assert_eq!(
            at("left", true, false, true),
            Some(Action::Focus(Dir::Left))
        );
        assert_eq!(at("v", true, true, false), Some(Action::Paste));
        assert_eq!(at("insert", false, true, false), Some(Action::Paste));
        assert_eq!(at("left", true, true, false), None, "a shell's to have");
        assert_eq!(
            at("1", false, false, true),
            None,
            "Alt with a digit is a shell's"
        );
        let altgr = Keystroke {
            key_char: Some("{".into()),
            ..ks("7", true, false, true, false)
        };
        assert_eq!(k.action(&altgr), None, "AltGr+7 types a brace");
    }

    #[test]
    fn on_macos_they_are_cmd_as_ghostty_has_them_there() {
        let k = Keys::new(&BTreeMap::new(), true);
        let cmd = |key, shift, alt| k.action(&ks(key, false, shift, alt, true));
        assert_eq!(cmd("d", false, false), Some(Action::NewPaneRight));
        assert_eq!(cmd("d", true, false), Some(Action::NewPaneDown));
        assert_eq!(
            cmd("}", true, false),
            Some(Action::NextTab),
            "as typed with Shift"
        );
        assert_eq!(cmd("]", true, false), Some(Action::NextTab));
        assert_eq!(cmd("up", false, true), Some(Action::Focus(Dir::Up)));
        assert_eq!(cmd("2", false, false), Some(Action::Tab(2)));
    }

    #[test]
    fn on_macos_the_linux_and_windows_keys_work_too() {
        let mac = Keys::new(&BTreeMap::new(), true);
        let pc = Keys::new(&BTreeMap::new(), false);
        for (key, ctrl, shift, alt) in [
            ("t", true, true, false),
            ("o", true, true, false),
            ("e", true, true, false),
            ("w", true, true, false),
            ("pagedown", true, false, false),
            ("pageup", true, false, false),
            ("insert", false, true, false),
            ("3", true, false, true),
            ("9", true, false, true),
            ("left", true, false, true),
            ("up", true, false, true),
        ] {
            let k = ks(key, ctrl, shift, alt, false);
            assert!(mac.action(&k).is_some(), "{key}");
            assert_eq!(mac.action(&k), pc.action(&k), "{key}");
        }
    }

    #[test]
    fn the_keys_table_changes_an_action_or_turns_it_off_and_lets_go_of_what_it_cannot_read() {
        let t: toml::Value = toml::from_str(
            r#"
new_tab = "ctrl+alt+n"
leave_pane = ""
paste = ["ctrl+shift+v", "ctrl+v"]
focus_left = 3
nonsense = "ctrl+x"
next_tab = "hyper+tab"
"#,
        )
        .unwrap();
        let c = changed(Some(&t));
        assert_eq!(
            c.keys().cloned().collect::<Vec<_>>(),
            ["leave_pane", "new_tab", "paste"]
        );
        let k = Keys::new(&c, false);
        let at = |key, ctrl, shift, alt| k.action(&ks(key, ctrl, shift, alt, false));
        assert_eq!(at("n", true, false, true), Some(Action::NewTab));
        assert_eq!(at("t", true, true, false), None, "its default replaced");
        assert_eq!(at("w", true, true, false), None, "turned off");
        assert_eq!(at("v", true, false, false), Some(Action::Paste));
        assert_eq!(
            at("left", true, false, true),
            Some(Action::Focus(Dir::Left))
        );
        assert_eq!(at("tab", true, false, false), Some(Action::NextTab));
    }

    #[test]
    fn every_action_has_a_name_and_a_default() {
        let names = named();
        for mac in [false, true] {
            let k = Keys::new(&BTreeMap::new(), mac);
            for (_, a) in &names {
                assert!(k.0.iter().any(|(_, b)| b == a), "{a:?} on mac {mac}");
            }
        }
    }
}
