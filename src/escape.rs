//! The escapes on a terminal, as ssh's: the escape character right after Enter, then a key.

/// What the keys typed come to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// bytes for the session
    Send(Vec<u8>),
    /// `~d`: the client exits, the session keeps running
    Detach,
    /// `~.`: the session ends for every client
    Close,
    /// `~s`
    Status,
    /// `~?`
    Help,
    /// `~m`: the sessions box
    Menu,
}

/// Reads a client's keys. After a [`Action::Detach`] or [`Action::Close`] it ignores whatever follows.
pub struct Escaper {
    esc: Option<u8>,
    line_start: bool,
    held: bool,
    ended: bool,
}

impl Escaper {
    /// `None`: no escapes, every byte passes through.
    pub fn new(esc: Option<u8>) -> Escaper {
        Escaper {
            esc,
            line_start: true,
            held: false,
            ended: false,
        }
    }

    /// whether the escape character was the last key, waiting for the one after it
    pub fn held(&self) -> bool {
        self.held
    }

    pub fn feed(&mut self, input: &[u8]) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut plain = Vec::new();
        for &b in input {
            if self.ended {
                break;
            }
            let Some(esc) = self.esc else {
                plain.push(b);
                continue;
            };
            if self.held {
                self.held = false;
                let action = match b {
                    _ if b == esc => {
                        plain.push(esc);
                        self.line_start = false;
                        continue;
                    }
                    b'd' => Action::Detach,
                    b'.' => Action::Close,
                    b's' => Action::Status,
                    b'?' => Action::Help,
                    b'm' => Action::Menu,
                    _ => {
                        plain.extend([esc, b]);
                        self.line_start = is_newline(b);
                        continue;
                    }
                };
                if !plain.is_empty() {
                    actions.push(Action::Send(std::mem::take(&mut plain)));
                }
                self.ended = matches!(action, Action::Detach | Action::Close);
                self.line_start = true;
                actions.push(action);
            } else if self.line_start && b == esc {
                self.held = true;
            } else {
                plain.push(b);
                self.line_start = is_newline(b);
            }
        }
        if !plain.is_empty() {
            actions.push(Action::Send(plain));
        }
        actions
    }
}

fn is_newline(b: u8) -> bool {
    b == b'\r' || b == b'\n'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn send(s: &str) -> Action {
        Action::Send(s.as_bytes().to_vec())
    }

    fn run(esc: Option<u8>, input: &str) -> Vec<Action> {
        Escaper::new(esc).feed(input.as_bytes())
    }

    /// adjacent sends joined, so that a split input compares with a whole one
    fn joined(actions: Vec<Action>) -> Vec<Action> {
        let mut out: Vec<Action> = Vec::new();
        for a in actions {
            match (out.last_mut(), a) {
                (Some(Action::Send(prev)), Action::Send(more)) => prev.extend(more),
                (_, a) => out.push(a),
            }
        }
        out
    }

    #[test]
    fn plain_input_passes_through_as_one_send() {
        assert_eq!(run(Some(b'~'), "ls -l\r"), vec![send("ls -l\r")]);
    }

    #[test]
    fn no_input_is_no_actions() {
        assert_eq!(run(Some(b'~'), ""), vec![]);
    }

    #[test]
    fn the_escape_at_the_very_start_is_held_until_the_next_key() {
        let mut e = Escaper::new(Some(b'~'));
        assert_eq!(e.feed(b"~"), vec![]);
        assert!(e.held(), "what the strip waits on");
        assert_eq!(e.feed(b"d"), vec![Action::Detach]);
    }

    #[test]
    fn each_key_after_the_escape_is_its_action() {
        for (keys, action) in [
            ("~d", Action::Detach),
            ("~.", Action::Close),
            ("~s", Action::Status),
            ("~?", Action::Help),
            ("~m", Action::Menu),
        ] {
            assert_eq!(run(Some(b'~'), keys), vec![action], "{keys}");
        }
    }

    #[test]
    fn the_escape_twice_sends_it_once() {
        assert_eq!(run(Some(b'~'), "~~"), vec![send("~")]);
    }

    #[test]
    fn the_escape_and_another_key_both_pass_through() {
        assert_eq!(run(Some(b'~'), "~x"), vec![send("~x")]);
    }

    #[test]
    fn the_escape_in_the_middle_of_a_line_is_plain() {
        assert_eq!(run(Some(b'~'), "ls ~d"), vec![send("ls ~d")]);
    }

    #[test]
    fn the_escape_after_enter_is_recognized_with_either_return_or_newline() {
        assert_eq!(
            run(Some(b'~'), "ls\r~d"),
            vec![send("ls\r"), Action::Detach]
        );
        assert_eq!(run(Some(b'~'), "ls\n~."), vec![send("ls\n"), Action::Close]);
    }

    #[test]
    fn the_escape_after_a_literal_escape_is_not_at_a_line_start() {
        assert_eq!(run(Some(b'~'), "~~~d"), vec![send("~~d")]);
    }

    #[test]
    fn a_passed_through_pair_ending_in_enter_leaves_the_next_key_at_a_line_start() {
        assert_eq!(run(Some(b'~'), "~\r~d"), vec![send("~\r"), Action::Detach]);
    }

    #[test]
    fn a_passed_through_pair_not_ending_in_enter_leaves_the_line() {
        assert_eq!(run(Some(b'~'), "~x~d"), vec![send("~x~d")]);
    }

    #[test]
    fn status_and_help_leave_the_escaper_at_a_line_start() {
        assert_eq!(
            run(Some(b'~'), "~s~?~dls"),
            vec![Action::Status, Action::Help, Action::Detach]
        );
    }

    #[test]
    fn input_before_an_action_is_sent_first_and_input_after_help_is_still_read() {
        assert_eq!(
            run(Some(b'~'), "a\r~?b\r~sc"),
            vec![
                send("a\r"),
                Action::Help,
                send("b\r"),
                Action::Status,
                send("c")
            ]
        );
    }

    #[test]
    fn nothing_after_a_detach_or_a_close_is_read() {
        let mut e = Escaper::new(Some(b'~'));
        assert_eq!(e.feed(b"~dls\r"), vec![Action::Detach]);
        assert_eq!(e.feed(b"more"), vec![]);
        assert_eq!(run(Some(b'~'), "~.ls"), vec![Action::Close]);
    }

    #[test]
    fn another_escape_character_works_the_same() {
        assert_eq!(
            run(Some(b'^'), "ls ^d\r^d~d"),
            vec![send("ls ^d\r"), Action::Detach]
        );
        assert_eq!(run(Some(b'^'), "~d"), vec![send("~d")]);
    }

    #[test]
    fn with_no_escape_character_everything_passes_through() {
        assert_eq!(run(None, "~d\r~.~~"), vec![send("~d\r~.~~")]);
    }

    #[test]
    fn input_split_anywhere_acts_as_when_whole() {
        for input in [
            "~d",
            "~.",
            "ls\r~s\r~?x",
            "~~a\r~~",
            "a~d\r~x\r~\r~d",
            "~\n~.rest",
            "ls ~d\r\r~~~d",
        ] {
            let whole = joined(run(Some(b'~'), input));
            let bytes = input.as_bytes();
            for at in 0..=bytes.len() {
                let mut e = Escaper::new(Some(b'~'));
                let mut got = e.feed(&bytes[..at]);
                got.extend(e.feed(&bytes[at..]));
                assert_eq!(joined(got), whole, "{input:?} split at {at}");
            }
            let mut e = Escaper::new(Some(b'~'));
            let mut got = Vec::new();
            for b in bytes {
                got.extend(e.feed(&[*b]));
            }
            assert_eq!(joined(got), whole, "{input:?} a byte at a time");
        }
    }
}
