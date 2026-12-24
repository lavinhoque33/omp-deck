use desktop::{Dir, NativeAction};
use gpui::KeyDownEvent;

#[derive(Clone, Copy)]
pub(super) enum Shortcut {
    Open(NativeAction),
    CycleTab(isize),
    MovePane(Dir),
    ZoomPane,
    ResizeFont(i8),
    Reopen,
    /// Put the selected text into the message.
    Quote,
}

/// Exact chords: AltGr and IME text do not become workspace commands. XKB can
/// report the shifted punctuation, whereas Windows generally reports its base key.
pub(super) fn workspace(event: &KeyDownEvent) -> Option<Shortcut> {
    use NativeAction::*;
    use Shortcut::*;
    let k = &event.keystroke;
    let m = k.modifiers;
    if event.prefer_character_input || m.platform || m.function {
        return None;
    }
    Some(match (m.control, m.shift, m.alt, k.key.as_str()) {
        (true, false, false, "pageup") => CycleTab(-1),
        (true, false, false, "pagedown") => CycleTab(1),
        (true, false, true, "left") => MovePane(Dir::Left),
        (true, false, true, "right") => MovePane(Dir::Right),
        (true, false, true, "up") => MovePane(Dir::Up),
        (true, false, true, "down") => MovePane(Dir::Down),
        (true, _, false, "+") | (true, true, false, "=") => ResizeFont(1),
        (true, _, false, "_") | (true, true, false, "-") => ResizeFont(-1),
        (true, _, false, ")") | (true, true, false, "0") => ResizeFont(0),
        (true, false, false, ",") => Open(Settings),
        (true, true, true, "l") => Quote,
        (true, true, false, "m") => ZoomPane,
        (true, true, false, "t") => Reopen,
        (true, true, false, "k") => Open(Palette),
        (true, true, false, "e") => Open(Switcher),
        (true, true, false, "u") => Open(Usage),
        (true, true, false, "i") => Open(NeedsYou),
        (true, true, false, "n") => Open(NextWaiting),
        (true, true, false, "g") => Open(Changes),
        (true, true, false, "o") => Open(Browser),
        (true, true, false, "f") => Open(Files),
        (true, true, false, "j") => Open(Shell),
        (true, true, false, "b") => Open(Tree),
        (true, true, false, "a") => Open(Agents),
        (true, true, false, "s") => Open(Sessions),
        (false, false, true, "p") => Open(Models),
        _ => return None,
    })
}

pub(crate) fn command_overlay(event: &KeyDownEvent) -> Option<NativeAction> {
    match workspace(event) {
        Some(Shortcut::Open(action @ (NativeAction::Palette | NativeAction::Switcher))) => {
            Some(action)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Keystroke;

    fn key(key: &'static str) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke::parse(key).unwrap(),
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn font_chords_accept_both_folded_and_unfolded_platform_keys() {
        for (folded, base, step) in [("+", "=", 1), ("_", "-", -1), (")", "0", 0)] {
            let mut event = key("ctrl-shift-=");
            event.keystroke.key = base.into();
            assert!(matches!(workspace(&event), Some(Shortcut::ResizeFont(n)) if n == step));
            event.keystroke.key = folded.into();
            event.keystroke.modifiers.shift = false;
            assert!(matches!(workspace(&event), Some(Shortcut::ResizeFont(n)) if n == step));
        }
        assert!(workspace(&key("ctrl-=")).is_none());
        assert!(workspace(&key("ctrl-alt-shift-right")).is_none());
    }

    #[test]
    fn only_the_whole_chord_quotes_the_selection() {
        assert!(matches!(
            workspace(&key("ctrl-alt-shift-l")),
            Some(Shortcut::Quote)
        ));
        // Omp's own keys.
        for other in ["ctrl-l", "alt-l", "ctrl-alt-l", "alt-shift-l"] {
            assert!(!matches!(workspace(&key(other)), Some(Shortcut::Quote)));
        }
    }

    #[test]
    fn a_terminals_own_line_feed_does_not_open_the_shell() {
        assert!(matches!(
            workspace(&key("ctrl-shift-j")),
            Some(Shortcut::Open(NativeAction::Shell))
        ));
        assert!(workspace(&key("ctrl-j")).is_none());
        assert!(workspace(&key("ctrl-alt-j")).is_none());
    }

    #[test]
    fn text_input_and_extra_modifiers_do_not_toggle_commands() {
        let mut popup = key("ctrl-shift-k");
        assert_eq!(command_overlay(&popup), Some(NativeAction::Palette));
        popup.prefer_character_input = true;
        assert_eq!(command_overlay(&popup), None);
        assert_eq!(command_overlay(&key("ctrl-alt-shift-k")), None);
        assert!(workspace(&key("shift-up")).is_none());
    }
}
