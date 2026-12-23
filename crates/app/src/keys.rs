//! GDK's keys as `galley_view::navigation` knows them, and by name for `--press`.

use galley_view::navigation::{self, Action};
use gtk::gdk::{Key, ModifierType};

/// The action for a key pressed with `modifiers`, if it has one.
pub(crate) fn action(key: Key, modifiers: ModifierType) -> Option<Action> {
    use navigation::Key as Known;
    let key = match key {
        Key::Up | Key::KP_Up => Known::Up,
        Key::Down | Key::KP_Down => Known::Down,
        Key::Left => Known::Left,
        Key::Right => Known::Right,
        Key::Page_Up | Key::KP_Page_Up => Known::PageUp,
        Key::Page_Down | Key::KP_Page_Down => Known::PageDown,
        Key::Home | Key::KP_Home => Known::Home,
        Key::End | Key::KP_End => Known::End,
        Key::BackSpace => Known::Backspace,
        Key::F3 => Known::F3,
        Key::F5 => Known::F5,
        Key::KP_Add => Known::Char('+'),
        Key::KP_Subtract => Known::Char('-'),
        Key::KP_0 => Known::Char('0'),
        Key::space | Key::plus | Key::equal | Key::minus | Key::_0 => {
            Known::Char(key.to_unicode()?)
        }
        _ => Known::Char(
            key.to_unicode()
                .filter(char::is_ascii_alphabetic)?
                .to_ascii_lowercase(),
        ),
    };
    let held = navigation::Modifiers {
        control: modifiers.contains(ModifierType::CONTROL_MASK),
        shift: modifiers.contains(ModifierType::SHIFT_MASK),
        alt: modifiers.contains(ModifierType::ALT_MASK),
        desktop: modifiers.intersects(
            ModifierType::SUPER_MASK | ModifierType::HYPER_MASK | ModifierType::META_MASK,
        ),
    };
    navigation::action(key, held)
}

/// A key written as GDK names it, after any of `ctrl+`, `shift+` and `alt+` (`ctrl+plus`,
/// `Page_Down`), for `--press`.
pub(crate) fn parse_key(text: &str) -> Option<(Key, ModifierType)> {
    let mut modifiers = ModifierType::empty();
    let mut rest = text;
    loop {
        let lower = rest.to_ascii_lowercase();
        let (modifier, length) = if lower.starts_with("ctrl+") {
            (ModifierType::CONTROL_MASK, 5)
        } else if lower.starts_with("shift+") {
            (ModifierType::SHIFT_MASK, 6)
        } else if lower.starts_with("alt+") {
            (ModifierType::ALT_MASK, 4)
        } else {
            break;
        };
        modifiers |= modifier;
        rest = rest.get(length..)?;
    }
    Some((Key::from_name(rest)?, modifiers))
}

#[cfg(test)]
mod tests {
    use galley_view::navigation::{Scroll, Zoom};

    use super::*;

    const NONE: ModifierType = ModifierType::empty();
    const CTRL: ModifierType = ModifierType::CONTROL_MASK;
    const SHIFT: ModifierType = ModifierType::SHIFT_MASK;
    const ALT: ModifierType = ModifierType::ALT_MASK;

    #[test]
    fn keys_scroll_zoom_reload_and_close() {
        let cases = [
            (Key::Down, NONE, Some(Action::Scroll(Scroll::LineDown))),
            (Key::KP_Up, NONE, Some(Action::Scroll(Scroll::LineUp))),
            (Key::Page_Down, NONE, Some(Action::Scroll(Scroll::PageDown))),
            (Key::KP_Page_Up, NONE, Some(Action::Scroll(Scroll::PageUp))),
            (Key::space, NONE, Some(Action::Scroll(Scroll::PageDown))),
            (Key::space, SHIFT, Some(Action::Scroll(Scroll::PageUp))),
            (Key::Home, NONE, Some(Action::Scroll(Scroll::Top))),
            (Key::Home, CTRL, Some(Action::Scroll(Scroll::Top))),
            (Key::KP_End, NONE, Some(Action::Scroll(Scroll::Bottom))),
            (Key::End, CTRL, Some(Action::Scroll(Scroll::Bottom))),
            (Key::Left, ALT, Some(Action::Back)),
            (Key::Right, ALT, Some(Action::Forward)),
            (Key::Right, NONE, None),
            (Key::Right, CTRL, None),
            (Key::e, CTRL, Some(Action::Edit)),
            (Key::E, CTRL, Some(Action::Edit)),
            (Key::e, NONE, None),
            (Key::e, ALT, None),
            (Key::BackSpace, NONE, Some(Action::Back)),
            (Key::plus, CTRL, Some(Action::Zoom(Zoom::In))),
            (Key::plus, CTRL | SHIFT, Some(Action::Zoom(Zoom::In))),
            (Key::equal, CTRL, Some(Action::Zoom(Zoom::In))),
            (Key::KP_Add, CTRL, Some(Action::Zoom(Zoom::In))),
            (Key::minus, CTRL, Some(Action::Zoom(Zoom::Out))),
            (Key::KP_Subtract, CTRL, Some(Action::Zoom(Zoom::Out))),
            (Key::_0, CTRL, Some(Action::Zoom(Zoom::Reset))),
            (Key::_0, CTRL | SHIFT, Some(Action::Zoom(Zoom::Reset))),
            (Key::Home, ModifierType::SUPER_MASK, None),
            (Key::r, CTRL | ModifierType::META_MASK, None),
            (Key::r, CTRL, Some(Action::Reload)),
            (Key::F5, NONE, Some(Action::Reload)),
            (Key::w, CTRL, Some(Action::Close)),
            (Key::Q, CTRL, Some(Action::Close)),
            (Key::f, CTRL, Some(Action::Find)),
            (Key::F3, NONE, Some(Action::FindNext)),
            (Key::F3, SHIFT, Some(Action::FindPrevious)),
            (Key::g, CTRL, Some(Action::FindNext)),
            (Key::G, CTRL | SHIFT, Some(Action::FindPrevious)),
            // Caps Lock does not get in the way.
            (Key::R, CTRL | ModifierType::LOCK_MASK, Some(Action::Reload)),
            // Wrong or extra modifiers: nothing.
            (Key::Left, NONE, None),
            (Key::Down, CTRL, None),
            (Key::Up, CTRL, None),
            (Key::Page_Up, SHIFT, None),
            (Key::Down, SHIFT, None),
            (Key::Page_Down, ALT, None),
            (Key::space, CTRL, None),
            (Key::Home, SHIFT, None),
            (Key::End, ALT, None),
            (Key::BackSpace, CTRL, None),
            (Key::plus, NONE, None),
            (Key::minus, CTRL | SHIFT, None),
            (Key::_0, NONE, None),
            (Key::r, NONE, None),
            (Key::F5, CTRL, None),
            (Key::w, NONE, None),
            (Key::q, ALT, None),
            (Key::a, NONE, None),
            (Key::f, NONE, None),
            (Key::F3, CTRL, None),
        ];
        for (key, modifiers, expected) in cases {
            assert_eq!(action(key, modifiers), expected, "{key:?} {modifiers:?}");
        }
    }

    #[test]
    fn keys_are_read_as_gdk_names_them() {
        assert_eq!(parse_key("Page_Down"), Some((Key::Page_Down, NONE)));
        assert_eq!(parse_key("ctrl+plus"), Some((Key::plus, CTRL)));
        assert_eq!(
            parse_key("Ctrl+Shift+plus"),
            Some((Key::plus, CTRL | SHIFT))
        );
        assert_eq!(parse_key("alt+Left"), Some((Key::Left, ALT)));
        assert_eq!(parse_key("ctrl+"), None);
        assert_eq!(parse_key("nonesuch"), None);
    }
}
