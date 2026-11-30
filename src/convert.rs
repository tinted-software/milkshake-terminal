use compact_str::CompactString;
use winit::keyboard::{Key, ModifiersState, NamedKey};

pub fn convert_key(key: &Key<&str>, text: Option<&str>) -> Option<CompactString> {
    convert_key_with_mods(key, text, ModifiersState::empty())
}

pub fn convert_key_with_mods(
    key: &Key<&str>,
    text: Option<&str>,
    mods: ModifiersState,
) -> Option<CompactString> {
    let shift = mods.shift_key();
    let alt = mods.alt_key();
    let ctrl = mods.control_key();

    let xterm_mod = match (shift, alt, ctrl) {
        (false, false, false) => None,
        (true, false, false) => Some(2),
        (false, true, false) => Some(3),
        (true, true, false) => Some(4),
        (false, false, true) => Some(5),
        (true, false, true) => Some(6),
        (false, true, true) => Some(7),
        (true, true, true) => Some(8),
    };

    let string: CompactString = match key {
        Key::Named(NamedKey::ArrowUp) => match xterm_mod {
            Some(m) => format!("\x1b[1;{m}A").into(),
            None => "\x1b[A".into(),
        },
        Key::Named(NamedKey::ArrowDown) => match xterm_mod {
            Some(m) => format!("\x1b[1;{m}B").into(),
            None => "\x1b[B".into(),
        },
        Key::Named(NamedKey::ArrowRight) => match xterm_mod {
            Some(m) => format!("\x1b[1;{m}C").into(),
            None => "\x1b[C".into(),
        },
        Key::Named(NamedKey::ArrowLeft) => match xterm_mod {
            Some(m) => format!("\x1b[1;{m}D").into(),
            None => "\x1b[D".into(),
        },
        Key::Named(NamedKey::Home) => match xterm_mod {
            Some(m) => format!("\x1b[1;{m}H").into(),
            None => "\x1b[H".into(),
        },
        Key::Named(NamedKey::End) => match xterm_mod {
            Some(m) => format!("\x1b[1;{m}F").into(),
            None => "\x1b[F".into(),
        },
        Key::Named(NamedKey::Insert) => match xterm_mod {
            Some(m) => format!("\x1b[2;{m}~").into(),
            None => "\x1b[2~".into(),
        },
        Key::Named(NamedKey::Delete) => match xterm_mod {
            Some(m) => format!("\x1b[3;{m}~").into(),
            None => "\x1b[3~".into(),
        },
        Key::Named(NamedKey::PageUp) => match xterm_mod {
            Some(m) => format!("\x1b[5;{m}~").into(),
            None => "\x1b[5~".into(),
        },
        Key::Named(NamedKey::PageDown) => match xterm_mod {
            Some(m) => format!("\x1b[6;{m}~").into(),
            None => "\x1b[6~".into(),
        },
        Key::Named(NamedKey::Backspace) => {
            if ctrl {
                "\x17".into()
            } else if alt {
                "\x1b\x7f".into()
            } else {
                "\x7f".into()
            }
        }
        Key::Named(NamedKey::Enter) => "\r".into(),
        Key::Named(NamedKey::Tab) => {
            if shift {
                "\x1b[Z".into()
            } else {
                "\t".into()
            }
        }
        Key::Named(NamedKey::Escape) => "\x1b".into(),
        Key::Character(character) => {
            if ctrl && *character == " " {
                "\x00".into()
            } else if alt && !ctrl {
                format!("\x1b{character}").into()
            } else {
                (*character).into()
            }
        }
        _ => {
            let t = text?;
            if alt && !ctrl {
                format!("\x1b{t}").into()
            } else {
                t.into()
            }
        }
    };

    Some(string)
}
