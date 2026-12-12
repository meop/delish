//! The keyboard: the key that opens delish's pane, caught in what the terminal sends, and the kitty keyboard's keys
//! turned back into the bytes a program gets that did not ask for them.
//!
//! A drawn session's terminal is kept in the kitty keyboard's disambiguating mode, so that Ctrl+` comes as
//! `CSI 96;5u`, apart from Ctrl+Space and Ctrl+@. A terminal without the kitty keyboard sends NUL for all three, so it
//! has no pane key: NUL stays the program's.

/// the modifier bits of a kitty key, one less than its modifiers parameter
pub const SHIFT: u32 = 1;
pub const ALT: u32 = 2;
pub const CTRL: u32 = 4;
const LOCKS: u32 = 64 | 128;

/// a key as the kitty keyboard reports it: `CSI code[:shifted[:base]] ; modifiers[:event] [; text] u`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kitty {
    pub code: u32,
    pub shifted: Option<u32>,
    /// the modifiers held, caps lock and num lock left out
    pub mods: u32,
    /// 1 pressed, 2 repeated, 3 let go
    pub event: u8,
}

impl Kitty {
    pub fn released(&self) -> bool {
        self.event == 3
    }
}

/// the key in a `CSI ... u`'s parameters, the `u` left off
pub fn kitty(params: &str) -> Option<Kitty> {
    let mut fields = params.split(';');
    let mut codes = fields.next()?.split(':');
    let code = codes.next()?.parse().ok()?;
    let shifted = codes.next().and_then(|c| c.parse().ok());
    let mut m = fields.next().unwrap_or("").split(':');
    let mods = match m.next() {
        None | Some("") => 1,
        Some(s) => s.parse::<u32>().ok()?,
    };
    let event = match m.next() {
        None | Some("") => 1,
        Some(s) => s.parse().ok()?,
    };
    Some(Kitty {
        code,
        shifted,
        mods: mods.saturating_sub(1) & !LOCKS,
        event,
    })
}

/// the length of the CSI at the start of `bytes`, when it is whole
fn csi_len(bytes: &[u8]) -> Option<usize> {
    if !bytes.starts_with(b"\x1b[") {
        return None;
    }
    bytes[2..]
        .iter()
        .position(|b| (0x40..=0x7e).contains(b))
        .map(|p| p + 3)
}

/// whether `bytes` is a kitty key or a terminal's answer cut short: `ESC [`, a digit or `?`, then digits, `;` and `:`,
/// its final byte still to come. Anything shorter, such as a typed `ESC [` (Alt+[), is not held for the next key
fn csi_cut(bytes: &[u8]) -> bool {
    bytes.len() > 2
        && bytes.starts_with(b"\x1b[")
        && (bytes[2].is_ascii_digit() || bytes[2] == b'?')
        && bytes[3..]
            .iter()
            .all(|b| b.is_ascii_digit() || *b == b';' || *b == b':')
}

/// whether Ctrl-C was typed, as a terminal without the kitty keyboard sends it or as one with it does
pub fn ctrl_c(bytes: &[u8]) -> bool {
    bytes.contains(&3)
        || (0..bytes.len()).any(|i| {
            csi_len(&bytes[i..])
                .and_then(|n| kitty_csi(&bytes[i..i + n]))
                .is_some_and(|k| k.code == 99 && k.mods == CTRL && !k.released())
        })
}

/// the kitty key a whole CSI is, if it is one
fn kitty_csi(csi: &[u8]) -> Option<Kitty> {
    let params = csi.strip_prefix(b"\x1b[")?.strip_suffix(b"u")?;
    kitty(std::str::from_utf8(params).ok()?)
}

/// the pane's key, as the kitty keyboard reports it: Ctrl+`
pub const PANE: &[u8] = b"\x1b[96;5u";

/// what a client's pane sends its session's host to show the prompt before the view's top, or after it: an APC
/// string, which no terminal sends as a key, so the host takes it out of the input whatever the program asked for
pub const PROMPT_BACK: &[u8] = b"\x1b_delish;prompt;back\x1b\\";
pub const PROMPT_ON: &[u8] = b"\x1b_delish;prompt;on\x1b\\";

/// whether a key is the pane's
pub fn is_pane(k: &Kitty) -> bool {
    k.code == 96 && k.mods == CTRL
}

/// what came of the keyboard
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Got {
    Keys(Vec<u8>),
    Pane,
    /// the terminal's answer to `CSI ? u`: it has the kitty keyboard
    Kitty(Vec<u8>),
    /// the terminal's primary device attributes, `CSI ? ... c`, the answer every terminal gives to `CSI c`: asked
    /// after `CSI ? u`, it comes after that answer, or alone from a terminal without the kitty keyboard
    Device(Vec<u8>),
}

/// what a client asks a terminal on starting, to learn from the answers whether it has the kitty keyboard
pub const ASK: &[u8] = b"\x1b[?u\x1b[c";

/// the pane's key in what the terminal sends: Ctrl+` pressed; Ctrl+` repeated or let go is dropped. `held`
/// keeps a CSI cut short at the end, for the next bytes
pub fn pane_keys(held: &mut Vec<u8>, bytes: &[u8]) -> Vec<Got> {
    let mut all = std::mem::take(held);
    all.extend_from_slice(bytes);
    let mut out = Vec::new();
    let mut keys = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let rest = &all[i..];
        if let Some(n) = csi_len(rest) {
            let csi = &rest[..n];
            if csi.starts_with(b"\x1b[?") && matches!(csi[n - 1], b'u' | b'c') {
                out.extend((!keys.is_empty()).then(|| Got::Keys(std::mem::take(&mut keys))));
                out.push(if csi[n - 1] == b'u' {
                    Got::Kitty(csi.to_vec())
                } else {
                    Got::Device(csi.to_vec())
                });
                i += n;
                continue;
            }
            match kitty_csi(csi) {
                Some(k) if is_pane(&k) => {
                    out.extend((!keys.is_empty()).then(|| Got::Keys(std::mem::take(&mut keys))));
                    if k.event == 1 {
                        out.push(Got::Pane);
                    }
                }
                _ => keys.extend_from_slice(&rest[..n]),
            }
            i += n;
            continue;
        }
        if csi_cut(rest) {
            *held = rest.to_vec();
            break;
        }
        keys.push(rest[0]);
        i += 1;
    }
    out.extend((!keys.is_empty()).then_some(Got::Keys(keys)));
    out
}

/// what a program asked of the kitty keyboard, which its keys are made to fit: the terminal is kept in its first mode
/// with alternate keys (flags 1 and 4), whatever the program asked
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// nothing: its keys are a terminal's own
    Nothing,
    /// the kitty keyboard without alternate keys: a key's shifted and base keys are taken out
    Kitty,
    /// alternate keys too, or a session with no screen: its keys go as they come
    Alternates,
}

/// a program's keys made to fit what it asked (`Asked`): each kitty key as the bytes a terminal sends without the
/// protocol, a key let go as nothing, or the key without its alternates, and the rest as it is. A paste is passed as it
/// is
#[derive(Debug, Default)]
pub struct Legacy {
    held: Vec<u8>,
    pasting: bool,
}

const PASTE_START: &[u8] = b"\x1b[200~";
const PASTE_END: &[u8] = b"\x1b[201~";

impl Legacy {
    pub fn feed(&mut self, bytes: &[u8], asked: Asked) -> Vec<u8> {
        let mut all = std::mem::take(&mut self.held);
        all.extend_from_slice(bytes);
        let mut out = Vec::with_capacity(all.len());
        let mut i = 0;
        while i < all.len() {
            let rest = &all[i..];
            if let Some(n) = csi_len(rest) {
                let csi = &rest[..n];
                if csi == PASTE_START {
                    self.pasting = true;
                } else if csi == PASTE_END {
                    self.pasting = false;
                }
                match (kitty_csi(csi).filter(|_| !self.pasting), asked) {
                    (Some(k), Asked::Nothing) => {
                        out.extend(legacy(&k).unwrap_or_else(|| csi.to_vec()))
                    }
                    (Some(_), Asked::Kitty) => out.extend(without_alternates(csi)),
                    _ => out.extend_from_slice(csi),
                }
                i += n;
                continue;
            }
            if csi_cut(rest) {
                self.held = rest.to_vec();
                break;
            }
            out.push(rest[0]);
            i += 1;
        }
        out
    }
}

/// a kitty key's CSI without the shifted and base keys after its code
fn without_alternates(csi: &[u8]) -> Vec<u8> {
    let params = &csi[2..csi.len() - 1];
    let first = params
        .iter()
        .position(|&b| b == b';')
        .unwrap_or(params.len());
    let code = params[..first]
        .split(|&b| b == b':')
        .next()
        .unwrap_or_default();
    [b"\x1b[", code, &params[first..], b"u"].concat()
}

/// the bytes a terminal without the kitty keyboard sends for a key; none for one let go or one it has no bytes for
fn legacy(k: &Kitty) -> Option<Vec<u8>> {
    if k.released() || k.mods & !(SHIFT | ALT | CTRL) != 0 {
        return Some(Vec::new());
    }
    let (shift, alt, ctrl) = (k.mods & SHIFT != 0, k.mods & ALT != 0, k.mods & CTRL != 0);
    let key = match k.code {
        27 => vec![0x1b],
        13 => vec![b'\r'],
        9 if shift => b"\x1b[Z".to_vec(),
        9 => vec![b'\t'],
        127 | 8 if ctrl => vec![0x08],
        127 | 8 => vec![0x7f],
        c @ 32..=126 => {
            let c = match k.shifted {
                Some(s) if shift => u8::try_from(s).ok()?,
                _ if shift => (c as u8).to_ascii_uppercase(),
                _ => c as u8,
            };
            vec![if ctrl { control(c) } else { c }]
        }
        // keys a legacy terminal has no bytes for (the keypad's own, media keys, modifiers alone)
        57344.. => return Some(Vec::new()),
        // a character past ASCII, as its UTF-8; with Ctrl held there are no bytes for it
        c @ 128.. => {
            let c = match k.shifted {
                Some(s) if shift => s,
                _ => c,
            };
            if ctrl {
                return Some(Vec::new());
            }
            char::from_u32(c)?.to_string().into_bytes()
        }
        _ => return None,
    };
    Some(if alt {
        [&[0x1b], &key[..]].concat()
    } else {
        key
    })
}

/// a character with Ctrl held, as xterm sends it
fn control(c: u8) -> u8 {
    match c {
        b' ' | b'@' | b'`' | b'2' => 0,
        b'a'..=b'z' => c - b'a' + 1,
        b'A'..=b'Z' => c - b'A' + 1,
        b'[' | b'3' => 0x1b,
        b'\\' | b'4' => 0x1c,
        b']' | b'5' => 0x1d,
        b'^' | b'~' | b'6' => 0x1e,
        b'/' | b'_' | b'-' | b'7' => 0x1f,
        b'?' | b'8' => 0x7f,
        _ => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn legacy_of(bytes: &[u8]) -> Vec<u8> {
        Legacy::default().feed(bytes, Asked::Nothing)
    }

    #[test]
    fn a_kitty_key_reads_its_code_shifted_key_modifiers_and_event() {
        assert_eq!(
            kitty("107:75:107;2:3"),
            Some(Kitty {
                code: 107,
                shifted: Some(75),
                mods: SHIFT,
                event: 3
            })
        );
        assert_eq!(kitty("27").map(|k| (k.mods, k.event)), Some((0, 1)));
        assert_eq!(
            kitty("97;69").map(|k| k.mods),
            Some(CTRL),
            "caps lock is no modifier"
        );
        assert_eq!(kitty("x"), None);
    }

    #[test]
    fn ctrl_backtick_pressed_is_the_pane_and_the_rest_is_keys() {
        let mut held = Vec::new();
        assert_eq!(
            pane_keys(&mut held, b"ab\x1b[96;5ucd\x00e"),
            [
                Got::Keys(b"ab".to_vec()),
                Got::Pane,
                Got::Keys(b"cd\x00e".to_vec())
            ],
            "nul is a key: a terminal without the kitty keyboard has no pane key"
        );
        assert_eq!(pane_keys(&mut held, b"\x1b[96;5:2u\x1b[96;5:3u"), []);
        assert_eq!(
            pane_keys(&mut held, b"\x1b[32;5u\x1b[96u\x1b[A"),
            [Got::Keys(b"\x1b[32;5u\x1b[96u\x1b[A".to_vec())],
            "ctrl+space, a plain backtick and an arrow are keys"
        );
    }

    #[test]
    fn the_terminals_answers_are_told_apart_from_keys_even_cut_short() {
        let mut held = Vec::new();
        assert_eq!(
            pane_keys(&mut held, b"a\x1b[?1u\x1b[?62;22"),
            [Got::Keys(b"a".to_vec()), Got::Kitty(b"\x1b[?1u".to_vec())]
        );
        assert_eq!(
            pane_keys(&mut held, b"c"),
            [Got::Device(b"\x1b[?62;22c".to_vec())]
        );
        assert_eq!(
            pane_keys(&mut held, b"\x1b[?62c"),
            [Got::Device(b"\x1b[?62c".to_vec())]
        );
    }

    #[test]
    fn a_csi_cut_short_waits_for_the_rest_but_a_lone_escape_does_not() {
        let mut held = Vec::new();
        assert_eq!(
            pane_keys(&mut held, b"x\x1b[96;"),
            [Got::Keys(b"x".to_vec())]
        );
        assert_eq!(pane_keys(&mut held, b"5u"), [Got::Pane]);
        assert_eq!(pane_keys(&mut held, b"\x1b"), [Got::Keys(b"\x1b".to_vec())]);
        let mut l = Legacy::default();
        assert_eq!(l.feed(b"\x1b[97;", Asked::Nothing), b"");
        assert_eq!(l.feed(b"5u", Asked::Nothing), [1]);
    }

    #[test]
    fn kitty_keys_become_the_bytes_a_terminal_without_it_sends() {
        for (kitty, bytes) in [
            (&b"\x1b[27u"[..], &b"\x1b"[..]),
            (b"\x1b[97;5u", &[1]),
            (b"\x1b[97;6u", &[1]),
            (b"\x1b[32;5u", &[0]),
            (b"\x1b[91;5u", &[0x1b]),
            (b"\x1b[97;3u", b"\x1ba"),
            (b"\x1b[97;7u", &[0x1b, 1]),
            (b"\x1b[97:65;4u", b"\x1bA"),
            (b"\x1b[49;4u", b"\x1b1"),
            (b"\x1b[49:33;4u", b"\x1b!"),
            (b"\x1b[13;3u", b"\x1b\r"),
            (b"\x1b[9;2u", b"\x1b[Z"),
            (b"\x1b[127;5u", &[8]),
            (b"\x1b[127;3u", &[0x1b, 0x7f]),
            (b"\x1b[97;1:3u", b""),
            (b"\x1b[97;9u", b""),
            (b"\x1b[57399u", b""),
            (b"\x1b[46:62;4u", b"\x1b>"),
            (b"\x1b[233;3u", "\x1bé".as_bytes()),
            (b"\x1b[233:201;4u", "\x1bÉ".as_bytes()),
            (b"\x1b[233;5u", b""),
        ] {
            assert_eq!(legacy_of(kitty), bytes, "{kitty:?}");
        }
    }

    #[test]
    fn what_is_not_a_kitty_key_and_a_paste_pass_as_they_are() {
        assert_eq!(
            legacy_of(b"ls\r\x1b[A\x1b[1;5C\x1b[5~"),
            b"ls\r\x1b[A\x1b[1;5C\x1b[5~"
        );
        let paste = b"\x1b[200~\x1b[97;5u\x1b[201~\x1b[97;5u";
        assert_eq!(legacy_of(paste), b"\x1b[200~\x1b[97;5u\x1b[201~\x01");
    }

    #[test]
    fn a_program_that_asked_for_kitty_keys_without_alternates_gets_none_and_one_that_asked_gets_them()
     {
        let keys = b"\x1b[46:62;4u\x1b[97:65:97;2:1u\x1b[97u\x1b[A";
        assert_eq!(
            Legacy::default().feed(keys, Asked::Kitty),
            b"\x1b[46;4u\x1b[97;2:1u\x1b[97u\x1b[A"
        );
        assert_eq!(Legacy::default().feed(keys, Asked::Alternates), keys);
    }

    #[test]
    fn a_typed_escape_bracket_is_not_held_for_the_next_key() {
        let mut held = Vec::new();
        assert_eq!(
            pane_keys(&mut held, b"\x1b["),
            [Got::Keys(b"\x1b[".to_vec())]
        );
        assert_eq!(pane_keys(&mut held, b"A"), [Got::Keys(b"A".to_vec())]);
        let mut l = Legacy::default();
        assert_eq!(l.feed(b"\x1b[", Asked::Nothing), b"\x1b[");
        assert_eq!(l.feed(b"A", Asked::Nothing), b"A");
    }

    #[test]
    fn ctrl_c_is_found_whichever_way_the_terminal_sends_it() {
        for typed in [
            &b"\x03"[..],
            b"a\x1b[99;5u",
            b"\x1b[99;5:1u",
            b"\x1b[99;133u",
        ] {
            assert!(ctrl_c(typed), "{typed:?}");
        }
        for typed in [&b"c"[..], b"\x1b[99;5:3u", b"\x1b[99;3u", b"\x1b[99u"] {
            assert!(!ctrl_c(typed), "{typed:?}");
        }
    }
}
