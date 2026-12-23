//! What a key pressed on the page means: the DOM key it is there, or something the panel does.

use desktop::browser::{BrowserGo, BrowserMod, BrowserStep};
use gpui::{KeyDownEvent, Modifiers};

use crate::terminal::punctuation_base;

#[derive(Debug, PartialEq)]
pub(super) enum Press {
    Step(BrowserStep),
    Go(BrowserGo),
    Copy {
        cut: bool,
    },
    Paste,
    /// Edit the address.
    Address,
}

pub(super) fn escape() -> BrowserStep {
    BrowserStep::Key {
        key: "Escape".into(),
        code: Some("Escape".into()),
        vk: Some(27),
        text: None,
        mods: Vec::new(),
    }
}

/// Browser keys that go through a page's history.
pub(super) fn go(ctrl: bool, alt: bool, shift: bool, key: &str) -> Option<BrowserGo> {
    match (ctrl, alt, shift, key) {
        (true, false, _, "r") | (false, false, false, "f5") => Some(BrowserGo::Reload),
        (false, true, false, "left") | (_, _, _, "back") => Some(BrowserGo::Back),
        (false, true, false, "right") | (_, _, _, "forward") => Some(BrowserGo::Forward),
        _ => None,
    }
}

/// `None` leaves the key to the app. `shift` is the real state of the modifier: Linux folds it
/// into the symbol it types.
pub(super) fn press(event: &KeyDownEvent, shift: bool) -> Option<Press> {
    let k = &event.keystroke;
    let m = k.modifiers;
    if m.platform || m.function {
        return None;
    }
    let typed = k.key_char.as_deref().filter(|t| !t.is_empty());
    // AltGr types characters: its Ctrl and Alt are not the page's business.
    let altgr = event.prefer_character_input && m.control && m.alt && typed.is_some();
    let (ctrl, alt) = (m.control && !altgr, m.alt && !altgr);
    let shift = shift || m.shift;
    if let Some(go) = go(ctrl, alt, shift, &k.key) {
        return Some(Press::Go(go));
    }
    match (ctrl, alt, shift, k.key.as_str()) {
        (true, false, false, "l") => return Some(Press::Address),
        (true, false, _, "c") | (true, false, false, "insert") | (_, _, _, "copy") => {
            return Some(Press::Copy { cut: false });
        }
        (true, false, _, "x") | (false, false, true, "delete") | (_, _, _, "cut") => {
            return Some(Press::Copy { cut: true });
        }
        (true, false, _, "v") | (false, false, true, "insert") | (_, _, _, "paste") => {
            return Some(Press::Paste);
        }
        _ => {}
    }
    let mods = mods(&Modifiers {
        control: ctrl,
        alt,
        shift,
        ..Default::default()
    });
    let command = ctrl || alt;
    if let Some((key, code, vk, text)) = named(&k.key) {
        return Some(Press::Step(BrowserStep::Key {
            key: key.to_owned(),
            code: Some(code.to_owned()),
            vk: Some(vk),
            text: text.filter(|_| !command).map(str::to_owned),
            mods,
        }));
    }
    if let Some(n) = k.key.strip_prefix('f').and_then(|n| n.parse::<u32>().ok())
        && (1..=24).contains(&n)
    {
        let name = format!("F{n}");
        return Some(Press::Step(BrowserStep::Key {
            key: name.clone(),
            code: Some(name),
            vk: Some(111 + n),
            text: None,
            mods,
        }));
    }
    // No key of the page's keyboard types it: composed, or of another script.
    if !command
        && let Some(text) = typed
        && !(text.len() == 1 && text.is_ascii())
    {
        return Some(Press::Step(BrowserStep::Text { text: text.into() }));
    }
    let single = |text: &str| {
        let mut chars = text.chars();
        chars.next().filter(|_| chars.next().is_none())
    };
    // The keypad's keys have names; what they type says which character it is.
    let base = single(&k.key).or_else(|| typed.and_then(single))?;
    let key = match typed.filter(|_| !command) {
        Some(text) => text.to_owned(),
        None if shift => base.to_ascii_uppercase().to_string(),
        None => base.to_string(),
    };
    let (code, vk) = place(base).unzip();
    Some(Press::Step(BrowserStep::Key {
        text: typed.filter(|_| !command).map(str::to_owned),
        key,
        code,
        vk,
        mods,
    }))
}

pub(super) fn mods(m: &Modifiers) -> Vec<BrowserMod> {
    [
        (m.shift, BrowserMod::Shift),
        (m.control, BrowserMod::Ctrl),
        (m.alt, BrowserMod::Alt),
        (m.platform, BrowserMod::Meta),
    ]
    .into_iter()
    .filter_map(|(held, name)| held.then_some(name))
    .collect()
}

type Named = (&'static str, &'static str, u32, Option<&'static str>);

fn named(key: &str) -> Option<Named> {
    Some(match key {
        "enter" => ("Enter", "Enter", 13, Some("\r")),
        "tab" => ("Tab", "Tab", 9, None),
        "space" => (" ", "Space", 32, Some(" ")),
        "backspace" => ("Backspace", "Backspace", 8, None),
        "escape" => ("Escape", "Escape", 27, None),
        "delete" => ("Delete", "Delete", 46, None),
        "insert" => ("Insert", "Insert", 45, None),
        "home" => ("Home", "Home", 36, None),
        "end" => ("End", "End", 35, None),
        "pageup" => ("PageUp", "PageUp", 33, None),
        "pagedown" => ("PageDown", "PageDown", 34, None),
        "left" => ("ArrowLeft", "ArrowLeft", 37, None),
        "up" => ("ArrowUp", "ArrowUp", 38, None),
        "right" => ("ArrowRight", "ArrowRight", 39, None),
        "down" => ("ArrowDown", "ArrowDown", 40, None),
        "menu" => ("ContextMenu", "ContextMenu", 93, None),
        _ => return None,
    })
}

/// The DOM `code` and Windows key code of the US key that types `base`.
fn place(base: char) -> Option<(String, u32)> {
    let base = base.to_ascii_lowercase();
    let mut name = [0; 4];
    let base = punctuation_base(base.encode_utf8(&mut name))
        .and_then(|b| b.chars().next())
        .unwrap_or(base);
    let (code, vk) = match base {
        'a'..='z' => {
            let upper = base.to_ascii_uppercase();
            return Some((format!("Key{upper}"), u32::from(upper)));
        }
        '0'..='9' => return Some((format!("Digit{base}"), u32::from(base))),
        ';' => ("Semicolon", 186),
        '=' => ("Equal", 187),
        ',' => ("Comma", 188),
        '-' => ("Minus", 189),
        '.' => ("Period", 190),
        '/' => ("Slash", 191),
        '`' => ("Backquote", 192),
        '[' => ("BracketLeft", 219),
        '\\' => ("Backslash", 220),
        ']' => ("BracketRight", 221),
        '\'' => ("Quote", 222),
        _ => return None,
    };
    Some((code.to_owned(), vk))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Keystroke;

    fn event(chord: &'static str, typed: Option<&str>) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                key_char: typed.map(str::to_owned),
                ..Keystroke::parse(chord).unwrap()
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn key(
        key: &str,
        code: &str,
        vk: u32,
        text: Option<&str>,
        mods: &[BrowserMod],
    ) -> Option<Press> {
        Some(Press::Step(BrowserStep::Key {
            key: key.into(),
            code: Some(code.into()),
            vk: Some(vk),
            text: text.map(Into::into),
            mods: mods.into(),
        }))
    }

    #[test]
    fn typed_characters_keep_their_us_key() {
        use BrowserMod::*;
        for (chord, typed, shift, wanted) in [
            ("a", "a", false, key("a", "KeyA", 65, Some("a"), &[])),
            (
                "shift-a",
                "A",
                true,
                key("A", "KeyA", 65, Some("A"), &[Shift]),
            ),
            // Linux folds Shift into the symbol, Windows reports the base key.
            ("!", "!", true, key("!", "Digit1", 49, Some("!"), &[Shift])),
            (
                "shift-1",
                "!",
                true,
                key("!", "Digit1", 49, Some("!"), &[Shift]),
            ),
            ("/", "/", false, key("/", "Slash", 191, Some("/"), &[])),
            ("space", " ", false, key(" ", "Space", 32, Some(" "), &[])),
        ] {
            assert_eq!(press(&event(chord, Some(typed)), shift), wanted, "{chord}");
        }
        // A keypad key has a name of its own.
        let mut pad = event("a", Some("+"));
        pad.keystroke.key = "add".into();
        assert_eq!(press(&pad, false), key("+", "Equal", 187, Some("+"), &[]));
        for other in ["é", "ж", "日本"] {
            let mut composed = event("a", Some(other));
            composed.keystroke.key = "eacute".into();
            assert_eq!(
                press(&composed, false),
                Some(Press::Step(BrowserStep::Text { text: other.into() }))
            );
        }
    }

    #[test]
    fn commands_of_the_page_type_nothing() {
        use BrowserMod::*;
        for (chord, typed, shift, wanted) in [
            (
                "enter",
                None,
                false,
                key("Enter", "Enter", 13, Some("\r"), &[]),
            ),
            (
                "ctrl-enter",
                None,
                false,
                key("Enter", "Enter", 13, None, &[Ctrl]),
            ),
            (
                "shift-tab",
                None,
                true,
                key("Tab", "Tab", 9, None, &[Shift]),
            ),
            (
                "escape",
                None,
                false,
                key("Escape", "Escape", 27, None, &[]),
            ),
            ("f12", None, false, key("F12", "F12", 123, None, &[])),
            ("ctrl-a", None, false, key("a", "KeyA", 65, None, &[Ctrl])),
            (
                "ctrl-shift-z",
                None,
                true,
                key("Z", "KeyZ", 90, None, &[Shift, Ctrl]),
            ),
            // Alt keeps the character it would have typed out of the page.
            (
                "alt-f",
                Some("f"),
                false,
                key("f", "KeyF", 70, None, &[Alt]),
            ),
            (
                "shift-left",
                None,
                true,
                key("ArrowLeft", "ArrowLeft", 37, None, &[Shift]),
            ),
        ] {
            assert_eq!(press(&event(chord, typed), shift), wanted, "{chord}");
        }
    }

    #[test]
    fn altgr_types_and_the_platform_key_belongs_to_the_app() {
        let mut altgr = event("ctrl-alt-q", Some("@"));
        altgr.prefer_character_input = true;
        assert_eq!(press(&altgr, false), key("@", "KeyQ", 81, Some("@"), &[]));
        assert_eq!(press(&event("super-a", Some("a")), false), None);
    }

    #[test]
    fn the_panel_keeps_clipboard_history_and_address_keys() {
        use Press::*;
        for (chord, wanted) in [
            ("ctrl-c", Copy { cut: false }),
            ("ctrl-insert", Copy { cut: false }),
            ("ctrl-x", Copy { cut: true }),
            ("shift-delete", Copy { cut: true }),
            ("ctrl-v", Paste),
            ("ctrl-shift-v", Paste),
            ("shift-insert", Paste),
            ("ctrl-l", Address),
            ("ctrl-r", Go(BrowserGo::Reload)),
            ("f5", Go(BrowserGo::Reload)),
            ("alt-left", Go(BrowserGo::Back)),
            ("alt-right", Go(BrowserGo::Forward)),
        ] {
            let e = event(chord, None);
            assert_eq!(
                press(&e, e.keystroke.modifiers.shift),
                Some(wanted),
                "{chord}"
            );
        }
    }
}
