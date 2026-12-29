//! What keys and the mouse send to the program, as xterm does.

use alacritty_terminal::term::TermMode;
use gpui_kit::{Modifiers, MouseButton};

/// The bytes for a key that does not arrive as text; `None` leaves it to the input handler.
pub fn key(name: &str, typed: Option<&str>, mods: Modifiers, mode: TermMode) -> Option<Vec<u8>> {
    let code = 1 + mods.shift as u8 + 2 * mods.alt as u8 + 4 * mods.control as u8;
    // Cursor keys and F1-F4 end in a letter, the rest in a number and a tilde.
    let letter = |c: char, ss3: bool| {
        let text = match (code, ss3) {
            (1, true) => format!("\x1bO{c}"),
            (1, false) => format!("\x1b[{c}"),
            _ => format!("\x1b[1;{code}{c}"),
        };
        Some(text.into_bytes())
    };
    let tilde = |n: u8| {
        let text = if code > 1 {
            format!("\x1b[{n};{code}~")
        } else {
            format!("\x1b[{n}~")
        };
        Some(text.into_bytes())
    };
    let app = mode.contains(TermMode::APP_CURSOR);
    let escaped = |byte: u8| {
        Some(if mods.alt {
            vec![0x1b, byte]
        } else {
            vec![byte]
        })
    };
    match name {
        "up" => letter('A', app),
        "down" => letter('B', app),
        "right" => letter('C', app),
        "left" => letter('D', app),
        "home" => letter('H', app),
        "end" => letter('F', app),
        "f1" => letter('P', true),
        "f2" => letter('Q', true),
        "f3" => letter('R', true),
        // Alt+F4 closes the window.
        "f4" if mods.alt => None,
        "f4" => letter('S', true),
        "f5" => tilde(15),
        "f6" => tilde(17),
        "f7" => tilde(18),
        "f8" => tilde(19),
        "f9" => tilde(20),
        "f10" => tilde(21),
        "f11" => tilde(23),
        "f12" => tilde(24),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        "enter" => escaped(b'\r'),
        "backspace" => escaped(if mods.control { 0x08 } else { 0x7f }),
        "tab" if mods.shift => Some(b"\x1b[Z".to_vec()),
        "tab" => Some(b"\t".to_vec()),
        "escape" => escaped(0x1b),
        // Ctrl+Alt is AltGr, which types characters.
        "space" if mods.control && !mods.alt => Some(vec![0]),
        k if mods.control && !mods.alt => match k.as_bytes() {
            [c @ b'a'..=b'z'] => Some(vec![c - b'a' + 1]),
            [b'@' | b'2'] => Some(vec![0]),
            [b'['] => Some(vec![0x1b]),
            [b'\\'] => Some(vec![0x1c]),
            [b']'] => Some(vec![0x1d]),
            [b'^' | b'6'] => Some(vec![0x1e]),
            [b'_' | b'/'] => Some(vec![0x1f]),
            _ => None,
        },
        k if mods.alt && !mods.control && k.chars().count() == 1 => {
            let text = match typed {
                Some(t) if !t.is_empty() => t.to_string(),
                _ if mods.shift => k.to_uppercase(),
                _ => k.to_string(),
            };
            Some(format!("\x1b{text}").into_bytes())
        }
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Press,
    Release,
    /// Movement, with or without a button held.
    Move,
}

pub fn button(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(0),
        MouseButton::Middle => Some(1),
        MouseButton::Right => Some(2),
        _ => None,
    }
}

/// The report for a mouse event at a zero-based screen cell, if the program asked for it.
/// Buttons 64 and 65 are the wheel; 3 means no button.
pub fn mouse(
    button: u8,
    action: Action,
    (column, line): (usize, usize),
    mods: Modifiers,
    mode: TermMode,
) -> Option<Vec<u8>> {
    if !mode.intersects(TermMode::MOUSE_MODE) {
        return None;
    }
    let mut code = button + 8 * mods.alt as u8 + 16 * mods.control as u8;
    if action == Action::Move {
        let wanted = mode.contains(TermMode::MOUSE_MOTION)
            || button != 3 && mode.contains(TermMode::MOUSE_DRAG);
        if !wanted {
            return None;
        }
        code += 32;
    }
    if mode.contains(TermMode::SGR_MOUSE) {
        let end = if action == Action::Release { 'm' } else { 'M' };
        return Some(format!("\x1b[<{code};{};{}{end}", column + 1, line + 1).into_bytes());
    }
    // The old form has one byte per number and no way to say which button was released.
    let code = if action == Action::Release { 3 } else { code };
    let at = |n: usize| (n + 33).min(255) as u8;
    Some(vec![0x1b, b'[', b'M', code + 32, at(column), at(line)])
}

#[cfg(test)]
mod tests {
    use alacritty_terminal::term::TermMode;
    use gpui_kit::Modifiers;

    fn mods(control: bool, alt: bool, shift: bool) -> Modifiers {
        Modifiers {
            control,
            alt,
            shift,
            ..Default::default()
        }
    }

    #[test]
    fn keys() {
        let none = TermMode::empty();
        let k = |name, m| super::key(name, None, m, none).map(|b| String::from_utf8(b).unwrap());
        let plain = mods(false, false, false);
        assert_eq!(k("up", plain).unwrap(), "\x1b[A");
        assert_eq!(k("left", mods(true, false, false)).unwrap(), "\x1b[1;5D");
        assert_eq!(k("f1", plain).unwrap(), "\x1bOP");
        assert_eq!(k("f10", plain).unwrap(), "\x1b[21~");
        assert_eq!(k("f5", mods(false, false, true)).unwrap(), "\x1b[15;2~");
        assert_eq!(k("b", mods(false, true, false)).unwrap(), "\x1bb");
        assert_eq!(k("c", mods(true, false, false)).unwrap(), "\x03");
        assert_eq!(k("a", plain), None);
        assert_eq!(k("q", mods(true, true, false)), None);
    }

    #[test]
    fn mouse_reports() {
        let m = |mode, action| super::mouse(0, action, (4, 2), mods(false, false, false), mode);
        assert_eq!(m(TermMode::empty(), super::Action::Press), None);
        let sgr = TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE;
        assert_eq!(m(sgr, super::Action::Press).unwrap(), b"\x1b[<0;5;3M");
        assert_eq!(m(sgr, super::Action::Release).unwrap(), b"\x1b[<0;5;3m");
        assert_eq!(m(sgr, super::Action::Move), None);
        let old = TermMode::MOUSE_REPORT_CLICK;
        assert_eq!(m(old, super::Action::Press).unwrap(), b"\x1b[M %#");
    }
}
