use crate::model::DesktopError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
    Super,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCode {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Space,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    CapsLock,
    PrintScreen,
    Pause,
    F(u8),
    Numpad(u8),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedKey {
    pub modifiers: Vec<Modifier>,
    pub key: KeyCode,
}

pub fn parse_key_spec(spec: &str) -> Result<ParsedKey, DesktopError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(DesktopError::invalid_args("Missing `key`"));
    }

    let parts: Vec<&str> = if trimmed == "+" {
        vec!["+"]
    } else if let Some(prefix) = trimmed.strip_suffix('+') {
        let prefix_trimmed = prefix.trim_end();
        if let Some(mods_part) = prefix_trimmed.strip_suffix('+') {
            let mut v: Vec<&str> = mods_part.split('+').collect();
            v.push("+");
            v
        } else {
            trimmed.split('+').collect()
        }
    } else {
        trimmed.split('+').collect()
    };

    let mut modifiers = Vec::new();
    let mut main_key: Option<KeyCode> = None;

    for (idx, raw_part) in parts.iter().enumerate() {
        let part = raw_part.trim();
        if part.is_empty() {
            return Err(DesktopError::invalid_args(format!(
                "Invalid key specification `{spec}`"
            )));
        }
        let is_last = idx + 1 == parts.len();
        if !is_last {
            if let Some(m) = parse_modifier(part) {
                if !modifiers.contains(&m) {
                    modifiers.push(m);
                }
                continue;
            }
            return Err(DesktopError::invalid_args(format!(
                "Unknown modifier `{part}` in `{spec}`"
            )));
        }

        main_key = Some(parse_single_key(part)?);
    }

    let Some(key) = main_key else {
        return Err(DesktopError::invalid_args(format!(
            "Missing key in `{spec}`"
        )));
    };

    Ok(ParsedKey { modifiers, key })
}

fn parse_modifier(raw: &str) -> Option<Modifier> {
    match raw.to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "control_l" | "control_r" => Some(Modifier::Ctrl),
        "alt" | "opt" | "option" | "alt_l" | "alt_r" => Some(Modifier::Alt),
        "shift" | "shift_l" | "shift_r" => Some(Modifier::Shift),
        "super" | "super_l" | "super_r" | "cmd" | "command" | "meta" | "win" | "windows" => {
            Some(Modifier::Super)
        }
        _ => None,
    }
}

fn parse_single_key(raw: &str) -> Result<KeyCode, DesktopError> {
    let mut chars = raw.chars();
    if let (Some(ch), None) = (chars.next(), chars.next()) {
        return Ok(KeyCode::Char(ch));
    }

    let lower = raw.to_ascii_lowercase();
    let code = match lower.as_str() {
        "return" | "enter" | "kp_enter" => KeyCode::Enter,
        "tab" | "iso_left_tab" => KeyCode::Tab,
        "backspace" | "bs" => KeyCode::Backspace,
        "escape" | "esc" => KeyCode::Escape,
        "space" => KeyCode::Space,
        "delete" | "del" => KeyCode::Delete,
        "insert" | "ins" => KeyCode::Insert,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "page_up" | "pageup" | "prior" | "pgup" => KeyCode::PageUp,
        "page_down" | "pagedown" | "next" | "pgdn" => KeyCode::PageDown,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "caps_lock" | "capslock" => KeyCode::CapsLock,
        "print" | "print_screen" | "printscreen" | "prtsc" => KeyCode::PrintScreen,
        "pause" | "break" => KeyCode::Pause,
        "plus" => KeyCode::Char('+'),
        "minus" => KeyCode::Char('-'),
        _ => {
            if let Some(num) = lower.strip_prefix("kp_") {
                if let Ok(n) = num.parse::<u8>() {
                    if n <= 9 {
                        return Ok(KeyCode::Numpad(n));
                    }
                }
            }
            if let Some(fnum) = lower.strip_prefix('f') {
                if let Ok(n) = fnum.parse::<u8>() {
                    if (1..=24).contains(&n) {
                        return Ok(KeyCode::F(n));
                    }
                }
            }
            return Err(DesktopError::invalid_args(format!(
                "Unsupported key `{raw}`"
            )));
        }
    };
    Ok(code)
}

/// Maps `KeyCode` to Windows `(Virtual-Key code, needs_shift)`.
pub fn to_windows_vk(key: KeyCode) -> Option<(u16, bool)> {
    let mut needs_shift = false;
    let vk = match key {
        KeyCode::Enter => 0x0D,
        KeyCode::Tab => 0x09,
        KeyCode::Backspace => 0x08,
        KeyCode::Escape => 0x1B,
        KeyCode::Space => 0x20,
        KeyCode::Delete => 0x2E,
        KeyCode::Insert => 0x2D,
        KeyCode::Home => 0x24,
        KeyCode::End => 0x23,
        KeyCode::PageUp => 0x21,
        KeyCode::PageDown => 0x22,
        KeyCode::Up => 0x26,
        KeyCode::Down => 0x28,
        KeyCode::Left => 0x25,
        KeyCode::Right => 0x27,
        KeyCode::CapsLock => 0x14,
        KeyCode::PrintScreen => 0x2C,
        KeyCode::Pause => 0x13,
        KeyCode::F(n) if (1..=24).contains(&n) => 0x6F + n as u16,
        KeyCode::Numpad(n) if n <= 9 => 0x60 + n as u16,
        KeyCode::Char(c) => match c {
            'a'..='z' => c.to_ascii_uppercase() as u16,
            'A'..='Z' => {
                needs_shift = true;
                c as u16
            }
            '0'..='9' => c as u16,
            '!' => { needs_shift = true; b'1' as u16 }
            '@' => { needs_shift = true; b'2' as u16 }
            '#' => { needs_shift = true; b'3' as u16 }
            '$' => { needs_shift = true; b'4' as u16 }
            '%' => { needs_shift = true; b'5' as u16 }
            '^' => { needs_shift = true; b'6' as u16 }
            '&' => { needs_shift = true; b'7' as u16 }
            '*' => { needs_shift = true; b'8' as u16 }
            '(' => { needs_shift = true; b'9' as u16 }
            ')' => { needs_shift = true; b'0' as u16 }
            ';' => 0xBA,
            ':' => { needs_shift = true; 0xBA }
            '=' => 0xBB,
            '+' => { needs_shift = true; 0xBB }
            ',' => 0xBC,
            '<' => { needs_shift = true; 0xBC }
            '-' => 0xBD,
            '_' => { needs_shift = true; 0xBD }
            '.' => 0xBE,
            '>' => { needs_shift = true; 0xBE }
            '/' => 0xBF,
            '?' => { needs_shift = true; 0xBF }
            '`' => 0xC0,
            '~' => { needs_shift = true; 0xC0 }
            '[' => 0xDB,
            '{' => { needs_shift = true; 0xDB }
            '\\' => 0xDC,
            '|' => { needs_shift = true; 0xDC }
            ']' => 0xDD,
            '}' => { needs_shift = true; 0xDD }
            '\'' => 0xDE,
            '"' => { needs_shift = true; 0xDE }
            ' ' => 0x20,
            _ => return None,
        },
        _ => return None,
    };
    Some((vk, needs_shift))
}

/// Returns true if a Windows virtual-key code requires `KEYEVENTF_EXTENDEDKEY`.
pub fn is_windows_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        0x21..=0x28 // PageUp, PageDown, End, Home, Left, Up, Right, Down
        | 0x2D..=0x2E // Insert, Delete
        | 0x2C // PrintScreen
        | 0x5B..=0x5D // LWin, RWin, Apps
        | 0x6F // Numpad Divide
        | 0x90 // NumLock
        | 0xA3 // RControl
        | 0xA5 // RMenu
    )
}

/// Maps `KeyCode` to `(macos_virtual_keycode, needs_shift)`.
#[allow(dead_code)]
pub fn to_macos_keycode_with_shift(key: KeyCode) -> Option<(u16, bool)> {
    let mut needs_shift = false;
    let code = match key {
        KeyCode::Enter => 0x24,
        KeyCode::Tab => 0x30,
        KeyCode::Space => 0x31,
        KeyCode::Backspace => 0x33,
        KeyCode::Escape => 0x35,
        KeyCode::CapsLock => 0x39,
        KeyCode::Insert => 0x72, // Help/Insert on Mac keyboards
        KeyCode::Delete => 0x75,
        KeyCode::Home => 0x73,
        KeyCode::End => 0x77,
        KeyCode::PageUp => 0x74,
        KeyCode::PageDown => 0x79,
        KeyCode::Left => 0x7B,
        KeyCode::Right => 0x7C,
        KeyCode::Down => 0x7D,
        KeyCode::Up => 0x7E,
        KeyCode::F(1) => 0x7A,
        KeyCode::F(2) => 0x78,
        KeyCode::F(3) => 0x63,
        KeyCode::F(4) => 0x76,
        KeyCode::F(5) => 0x60,
        KeyCode::F(6) => 0x61,
        KeyCode::F(7) => 0x62,
        KeyCode::F(8) => 0x64,
        KeyCode::F(9) => 0x65,
        KeyCode::F(10) => 0x6D,
        KeyCode::F(11) => 0x67,
        KeyCode::F(12) => 0x6F,
        KeyCode::F(13) => 0x69,
        KeyCode::F(14) => 0x6B,
        KeyCode::F(15) => 0x71,
        KeyCode::F(16) => 0x6A,
        KeyCode::F(17) => 0x40,
        KeyCode::F(18) => 0x4F,
        KeyCode::F(19) => 0x50,
        KeyCode::F(20) => 0x5A,
        KeyCode::Numpad(0) => 0x52,
        KeyCode::Numpad(1) => 0x53,
        KeyCode::Numpad(2) => 0x54,
        KeyCode::Numpad(3) => 0x55,
        KeyCode::Numpad(4) => 0x56,
        KeyCode::Numpad(5) => 0x57,
        KeyCode::Numpad(6) => 0x58,
        KeyCode::Numpad(7) => 0x59,
        KeyCode::Numpad(8) => 0x5B,
        KeyCode::Numpad(9) => 0x5C,
        KeyCode::Char(c) => {
            if c.is_ascii_uppercase() {
                needs_shift = true;
            }
            match c {
                'a' | 'A' => 0x00,
                's' | 'S' => 0x01,
                'd' | 'D' => 0x02,
                'f' | 'F' => 0x03,
                'h' | 'H' => 0x04,
                'g' | 'G' => 0x05,
                'z' | 'Z' => 0x06,
                'x' | 'X' => 0x07,
                'c' | 'C' => 0x08,
                'v' | 'V' => 0x09,
                'b' | 'B' => 0x0B,
                'q' | 'Q' => 0x0C,
                'w' | 'W' => 0x0D,
                'e' | 'E' => 0x0E,
                'r' | 'R' => 0x0F,
                'y' | 'Y' => 0x10,
                't' | 'T' => 0x11,
                '1' => 0x12,
                '!' => { needs_shift = true; 0x12 }
                '2' => 0x13,
                '@' => { needs_shift = true; 0x13 }
                '3' => 0x14,
                '#' => { needs_shift = true; 0x14 }
                '4' => 0x15,
                '$' => { needs_shift = true; 0x15 }
                '6' => 0x16,
                '^' => { needs_shift = true; 0x16 }
                '5' => 0x17,
                '%' => { needs_shift = true; 0x17 }
                '=' => 0x18,
                '+' => { needs_shift = true; 0x18 }
                '9' => 0x19,
                '(' => { needs_shift = true; 0x19 }
                '7' => 0x1A,
                '&' => { needs_shift = true; 0x1A }
                '-' => 0x1B,
                '_' => { needs_shift = true; 0x1B }
                '8' => 0x1C,
                '*' => { needs_shift = true; 0x1C }
                '0' => 0x1D,
                ')' => { needs_shift = true; 0x1D }
                ']' => 0x1E,
                '}' => { needs_shift = true; 0x1E }
                'o' | 'O' => 0x1F,
                'u' | 'U' => 0x20,
                '[' => 0x21,
                '{' => { needs_shift = true; 0x21 }
                'i' | 'I' => 0x22,
                'p' | 'P' => 0x23,
                'l' | 'L' => 0x25,
                'j' | 'J' => 0x26,
                '\'' => 0x27,
                '"' => { needs_shift = true; 0x27 }
                'k' | 'K' => 0x28,
                ';' => 0x29,
                ':' => { needs_shift = true; 0x29 }
                '\\' => 0x2A,
                '|' => { needs_shift = true; 0x2A }
                ',' => 0x2B,
                '<' => { needs_shift = true; 0x2B }
                '/' => 0x2C,
                '?' => { needs_shift = true; 0x2C }
                'n' | 'N' => 0x2D,
                'm' | 'M' => 0x2E,
                '.' => 0x2F,
                '>' => { needs_shift = true; 0x2F }
                '`' => 0x32,
                '~' => { needs_shift = true; 0x32 }
                ' ' => 0x31,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some((code, needs_shift))
}

/// Maps `KeyCode` to macOS Carbon virtual keycode.
#[allow(dead_code)]
pub fn to_macos_keycode(key: KeyCode) -> Option<u16> {
    to_macos_keycode_with_shift(key).map(|(code, _)| code)
}

/// Maps `ParsedKey` to an X11 keysym expression accepted by `xdotool key`.
#[allow(dead_code)]
pub fn to_x11_keysym(parsed: &ParsedKey) -> Option<String> {
    let key_str: String = match parsed.key {
        KeyCode::Enter => "Return".into(),
        KeyCode::Tab => "Tab".into(),
        KeyCode::Backspace => "BackSpace".into(),
        KeyCode::Escape => "Escape".into(),
        KeyCode::Space => "space".into(),
        KeyCode::Delete => "Delete".into(),
        KeyCode::Insert => "Insert".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::PageUp => "Page_Up".into(),
        KeyCode::PageDown => "Page_Down".into(),
        KeyCode::Up => "Up".into(),
        KeyCode::Down => "Down".into(),
        KeyCode::Left => "Left".into(),
        KeyCode::Right => "Right".into(),
        KeyCode::CapsLock => "Caps_Lock".into(),
        KeyCode::PrintScreen => "Print".into(),
        KeyCode::Pause => "Pause".into(),
        KeyCode::F(n) if (1..=24).contains(&n) => format!("F{n}"),
        KeyCode::Numpad(n) if n <= 9 => format!("KP_{n}"),
        KeyCode::Char(c) => match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' => c.to_string(),
            ' ' => "space".into(),
            '+' => "plus".into(),
            '-' => "minus".into(),
            '=' => "equal".into(),
            '.' => "period".into(),
            ',' => "comma".into(),
            '/' => "slash".into(),
            '\\' => "backslash".into(),
            ';' => "semicolon".into(),
            ':' => "colon".into(),
            '\'' => "apostrophe".into(),
            '"' => "quotedbl".into(),
            '[' => "bracketleft".into(),
            ']' => "bracketright".into(),
            '{' => "braceleft".into(),
            '}' => "braceright".into(),
            '(' => "parenleft".into(),
            ')' => "parenright".into(),
            '`' => "grave".into(),
            '~' => "asciitilde".into(),
            '_' => "underscore".into(),
            '!' => "exclam".into(),
            '@' => "at".into(),
            '#' => "numbersign".into(),
            '$' => "dollar".into(),
            '%' => "percent".into(),
            '^' => "asciicircum".into(),
            '&' => "ampersand".into(),
            '*' => "asterisk".into(),
            '<' => "less".into(),
            '>' => "greater".into(),
            '?' => "question".into(),
            '|' => "bar".into(),
            _ => return None,
        },
        _ => return None,
    };

    if parsed.modifiers.is_empty() {
        return Some(key_str);
    }

    let mut parts: Vec<&str> = parsed
        .modifiers
        .iter()
        .map(|m| match m {
            Modifier::Ctrl => "ctrl",
            Modifier::Alt => "alt",
            Modifier::Shift => "shift",
            Modifier::Super => "super",
        })
        .collect();
    parts.push(&key_str);
    Some(parts.join("+"))
}

/// Maps `KeyCode` to a numeric X11 keysym (`u32`) for `x11rb` XTest.
#[allow(dead_code)]
pub fn to_x11_keysym_code(key: KeyCode) -> Option<u32> {
    let ks = match key {
        KeyCode::Enter => 0xff0d,
        KeyCode::Tab => 0xff09,
        KeyCode::Backspace => 0xff08,
        KeyCode::Escape => 0xff1b,
        KeyCode::Space => 0x0020,
        KeyCode::Delete => 0xffff,
        KeyCode::Insert => 0xff63,
        KeyCode::Home => 0xff50,
        KeyCode::End => 0xff57,
        KeyCode::PageUp => 0xff55,
        KeyCode::PageDown => 0xff56,
        KeyCode::Up => 0xff52,
        KeyCode::Down => 0xff54,
        KeyCode::Left => 0xff51,
        KeyCode::Right => 0xff53,
        KeyCode::CapsLock => 0xffe5,
        KeyCode::PrintScreen => 0xff61,
        KeyCode::Pause => 0xff13,
        KeyCode::F(n) if (1..=24).contains(&n) => 0xffbd + (n as u32),
        KeyCode::Numpad(n) if n <= 9 => 0xffb0 + (n as u32),
        KeyCode::Char(c) => {
            let cp = c as u32;
            if (0x20..=0x7e).contains(&cp) || (0xa0..=0xff).contains(&cp) {
                cp
            } else {
                0x0100_0000 | cp
            }
        }
        _ => return None,
    };
    Some(ks)
}

/// Maps `KeyCode` to Linux evdev `(keycode, needs_shift)` from `linux/input-event-codes.h`.
/// Used by `ydotool key` across all Wayland compositors (GNOME, KDE, Hyprland, Sway, Niri).
#[allow(dead_code)]
pub fn to_linux_evdev_keycode(key: KeyCode) -> Option<(u16, bool)> {
    let mut needs_shift = false;
    let code = match key {
        KeyCode::Escape => 1,
        KeyCode::Backspace => 14,
        KeyCode::Tab => 15,
        KeyCode::Enter => 28,
        KeyCode::Space => 57,
        KeyCode::CapsLock => 58,
        KeyCode::F(1) => 59,
        KeyCode::F(2) => 60,
        KeyCode::F(3) => 61,
        KeyCode::F(4) => 62,
        KeyCode::F(5) => 63,
        KeyCode::F(6) => 64,
        KeyCode::F(7) => 65,
        KeyCode::F(8) => 66,
        KeyCode::F(9) => 67,
        KeyCode::F(10) => 68,
        KeyCode::F(11) => 87,
        KeyCode::F(12) => 88,
        KeyCode::F(13) => 183,
        KeyCode::F(14) => 184,
        KeyCode::F(15) => 185,
        KeyCode::F(16) => 186,
        KeyCode::F(17) => 187,
        KeyCode::F(18) => 188,
        KeyCode::F(19) => 189,
        KeyCode::F(20) => 190,
        KeyCode::F(21) => 191,
        KeyCode::F(22) => 192,
        KeyCode::F(23) => 193,
        KeyCode::F(24) => 194,
        KeyCode::PrintScreen => 99,
        KeyCode::Home => 102,
        KeyCode::Up => 103,
        KeyCode::PageUp => 104,
        KeyCode::Left => 105,
        KeyCode::Right => 106,
        KeyCode::End => 107,
        KeyCode::Down => 108,
        KeyCode::PageDown => 109,
        KeyCode::Insert => 110,
        KeyCode::Delete => 111,
        KeyCode::Pause => 119,
        KeyCode::Numpad(0) => 82,
        KeyCode::Numpad(1) => 79,
        KeyCode::Numpad(2) => 80,
        KeyCode::Numpad(3) => 81,
        KeyCode::Numpad(4) => 75,
        KeyCode::Numpad(5) => 76,
        KeyCode::Numpad(6) => 77,
        KeyCode::Numpad(7) => 71,
        KeyCode::Numpad(8) => 72,
        KeyCode::Numpad(9) => 73,
        KeyCode::Char(c) => {
            if c.is_ascii_uppercase() {
                needs_shift = true;
            }
            match c {
                '1' => 2,
                '!' => { needs_shift = true; 2 }
                '2' => 3,
                '@' => { needs_shift = true; 3 }
                '3' => 4,
                '#' => { needs_shift = true; 4 }
                '4' => 5,
                '$' => { needs_shift = true; 5 }
                '5' => 6,
                '%' => { needs_shift = true; 6 }
                '6' => 7,
                '^' => { needs_shift = true; 7 }
                '7' => 8,
                '&' => { needs_shift = true; 8 }
                '8' => 9,
                '*' => { needs_shift = true; 9 }
                '9' => 10,
                '(' => { needs_shift = true; 10 }
                '0' => 11,
                ')' => { needs_shift = true; 11 }
                '-' => 12,
                '_' => { needs_shift = true; 12 }
                '=' => 13,
                '+' => { needs_shift = true; 13 }
                'q' | 'Q' => 16,
                'w' | 'W' => 17,
                'e' | 'E' => 18,
                'r' | 'R' => 19,
                't' | 'T' => 20,
                'y' | 'Y' => 21,
                'u' | 'U' => 22,
                'i' | 'I' => 23,
                'o' | 'O' => 24,
                'p' | 'P' => 25,
                '[' => 26,
                '{' => { needs_shift = true; 26 }
                ']' => 27,
                '}' => { needs_shift = true; 27 }
                'a' | 'A' => 30,
                's' | 'S' => 31,
                'd' | 'D' => 32,
                'f' | 'F' => 33,
                'g' | 'G' => 34,
                'h' | 'H' => 35,
                'j' | 'J' => 36,
                'k' | 'K' => 37,
                'l' | 'L' => 38,
                ';' => 39,
                ':' => { needs_shift = true; 39 }
                '\'' => 40,
                '"' => { needs_shift = true; 40 }
                '`' => 41,
                '~' => { needs_shift = true; 41 }
                '\\' => 43,
                '|' => { needs_shift = true; 43 }
                'z' | 'Z' => 44,
                'x' | 'X' => 45,
                'c' | 'C' => 46,
                'v' | 'V' => 47,
                'b' | 'B' => 48,
                'n' | 'N' => 49,
                'm' | 'M' => 50,
                ',' => 51,
                '<' => { needs_shift = true; 51 }
                '.' => 52,
                '>' => { needs_shift = true; 52 }
                '/' => 53,
                '?' => { needs_shift = true; 53 }
                ' ' => 57,
                _ => return None,
            }
        }
        _ => return None,
    };
    Some((code, needs_shift))
}

/// Formats `ParsedKey` as `ydotool key` evdev `<code:1> ... <code:0>` arguments.
#[allow(dead_code)]
pub fn format_ydotool_key_args(parsed: &ParsedKey) -> Option<Vec<String>> {
    let (main_code, needs_shift) = to_linux_evdev_keycode(parsed.key)?;
    let mut mod_codes: Vec<u16> = parsed
        .modifiers
        .iter()
        .map(|m| match m {
            Modifier::Ctrl => 29,   // KEY_LEFTCTRL
            Modifier::Shift => 42,  // KEY_LEFTSHIFT
            Modifier::Alt => 56,    // KEY_LEFTALT
            Modifier::Super => 125, // KEY_LEFTMETA
        })
        .collect();
    if needs_shift && !mod_codes.contains(&42) {
        mod_codes.push(42);
    }
    let mut args = Vec::with_capacity(mod_codes.len() * 2 + 2);
    for &mc in &mod_codes {
        args.push(format!("{mc}:1"));
    }
    args.push(format!("{main_code}:1"));
    args.push(format!("{main_code}:0"));
    for &mc in mod_codes.iter().rev() {
        args.push(format!("{mc}:0"));
    }
    Some(args)
}

/// Formats `ParsedKey` as a `dotool` `key <chord>` command line.
#[allow(dead_code)]
pub fn format_dotool_key_spec(parsed: &ParsedKey) -> Option<String> {
    let mut needs_shift = false;
    let main: String = match parsed.key {
        KeyCode::Enter => "enter".into(),
        KeyCode::Tab => "tab".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Escape => "esc".into(),
        KeyCode::Space => "space".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::Insert => "insert".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::PageUp => "pageup".into(),
        KeyCode::PageDown => "pagedown".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::CapsLock => "capslock".into(),
        KeyCode::PrintScreen => "sysrq".into(),
        KeyCode::Pause => "pause".into(),
        KeyCode::F(n) if (1..=24).contains(&n) => format!("f{n}"),
        KeyCode::Numpad(n) if n <= 9 => format!("kp{n}"),
        KeyCode::Char(c) => {
            if c.is_ascii_uppercase() {
                needs_shift = true;
            }
            match c {
                'a'..='z' => c.to_string(),
                'A'..='Z' => c.to_ascii_lowercase().to_string(),
                '0'..='9' => c.to_string(),
                ' ' => "space".into(),
                '-' => "minus".into(),
                '_' => { needs_shift = true; "minus".into() }
                '=' => "equal".into(),
                '+' => { needs_shift = true; "equal".into() }
                '[' => "leftbrace".into(),
                '{' => { needs_shift = true; "leftbrace".into() }
                ']' => "rightbrace".into(),
                '}' => { needs_shift = true; "rightbrace".into() }
                ';' => "semicolon".into(),
                ':' => { needs_shift = true; "semicolon".into() }
                '\'' => "apostrophe".into(),
                '"' => { needs_shift = true; "apostrophe".into() }
                '`' => "grave".into(),
                '~' => { needs_shift = true; "grave".into() }
                '\\' => "backslash".into(),
                '|' => { needs_shift = true; "backslash".into() }
                ',' => "comma".into(),
                '<' => { needs_shift = true; "comma".into() }
                '.' => "dot".into(),
                '>' => { needs_shift = true; "dot".into() }
                '/' => "slash".into(),
                '?' => { needs_shift = true; "slash".into() }
                '!' => { needs_shift = true; "1".into() }
                '@' => { needs_shift = true; "2".into() }
                '#' => { needs_shift = true; "3".into() }
                '$' => { needs_shift = true; "4".into() }
                '%' => { needs_shift = true; "5".into() }
                '^' => { needs_shift = true; "6".into() }
                '&' => { needs_shift = true; "7".into() }
                '*' => { needs_shift = true; "8".into() }
                '(' => { needs_shift = true; "9".into() }
                ')' => { needs_shift = true; "0".into() }
                _ => return None,
            }
        }
        _ => return None,
    };
    let mut parts: Vec<String> = parsed
        .modifiers
        .iter()
        .map(|m| match m {
            Modifier::Ctrl => "ctrl".to_string(),
            Modifier::Shift => "shift".to_string(),
            Modifier::Alt => "alt".to_string(),
            Modifier::Super => "super".to_string(),
        })
        .collect();
    if needs_shift && !parts.iter().any(|p| p == "shift") {
        parts.push("shift".to_string());
    }
    parts.push(main);
    Some(parts.join("+"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_single_keys_and_chords() {
        let p1 = parse_key_spec("Return").unwrap();
        assert!(p1.modifiers.is_empty());
        assert_eq!(p1.key, KeyCode::Enter);
        assert_eq!(to_windows_vk(p1.key), Some((0x0D, false)));
        assert_eq!(to_x11_keysym(&p1).as_deref(), Some("Return"));

        let p2 = parse_key_spec("Ctrl+Shift+A").unwrap();
        assert_eq!(p2.modifiers, vec![Modifier::Ctrl, Modifier::Shift]);
        assert_eq!(p2.key, KeyCode::Char('A'));
        assert_eq!(to_windows_vk(p2.key), Some((b'A' as u16, true)));
        assert_eq!(to_x11_keysym(&p2).as_deref(), Some("ctrl+shift+A"));

        let p3 = parse_key_spec("super+c").unwrap();
        assert_eq!(p3.modifiers, vec![Modifier::Super]);
        assert_eq!(p3.key, KeyCode::Char('c'));
        assert_eq!(to_windows_vk(p3.key), Some((b'C' as u16, false)));
        assert_eq!(to_x11_keysym(&p3).as_deref(), Some("super+c"));

        let p4 = parse_key_spec("KP_0").unwrap();
        assert_eq!(p4.key, KeyCode::Numpad(0));
        assert_eq!(to_windows_vk(p4.key), Some((0x60, false)));
        assert_eq!(to_x11_keysym(&p4).as_deref(), Some("KP_0"));

        let p5 = parse_key_spec("F12").unwrap();
        assert_eq!(p5.key, KeyCode::F(12));
        assert_eq!(to_windows_vk(p5.key), Some((0x7B, false)));
        assert_eq!(to_x11_keysym(&p5).as_deref(), Some("F12"));

        let p6 = parse_key_spec("Ctrl+plus").unwrap();
        assert_eq!(to_x11_keysym(&p6).as_deref(), Some("ctrl+plus"));

        assert!(parse_key_spec("").is_err());
        assert!(parse_key_spec("bogus_key_xyz").is_err());
        assert!(parse_key_spec("notakey").is_err());

        assert_eq!(to_x11_keysym_code(KeyCode::Enter), Some(0xff0d));
        assert_eq!(to_x11_keysym_code(KeyCode::F(5)), Some(0xffc2));
        assert_eq!(to_x11_keysym_code(KeyCode::Char('a')), Some(0x61));
    }

    #[test]
    fn parses_plus_chords_and_windows_vk_shift_flags() {
        let p_plus = parse_key_spec("+").unwrap();
        assert!(p_plus.modifiers.is_empty());
        assert_eq!(p_plus.key, KeyCode::Char('+'));

        let ctrl_plus = parse_key_spec("Ctrl++").unwrap();
        assert_eq!(ctrl_plus.modifiers, vec![Modifier::Ctrl]);
        assert_eq!(ctrl_plus.key, KeyCode::Char('+'));

        let ctrl_shift_plus = parse_key_spec("Ctrl+Shift++").unwrap();
        assert_eq!(ctrl_shift_plus.modifiers, vec![Modifier::Ctrl, Modifier::Shift]);
        assert_eq!(ctrl_shift_plus.key, KeyCode::Char('+'));

        let spaced_plus = parse_key_spec("Ctrl + +").unwrap();
        assert_eq!(spaced_plus.modifiers, vec![Modifier::Ctrl]);
        assert_eq!(spaced_plus.key, KeyCode::Char('+'));

        assert!(parse_key_spec("Ctrl+").is_err());
        assert!(parse_key_spec("++").is_err());

        for (ch, expected_vk, expected_shift) in [
            ('+', 0xBB, true),
            ('=', 0xBB, false),
            (':', 0xBA, true),
            (';', 0xBA, false),
            ('?', 0xBF, true),
            ('/', 0xBF, false),
            ('{', 0xDB, true),
            ('[', 0xDB, false),
            ('"', 0xDE, true),
            ('\'', 0xDE, false),
            ('A', b'A' as u16, true),
            ('a', b'A' as u16, false),
        ] {
            assert_eq!(
                to_windows_vk(KeyCode::Char(ch)),
                Some((expected_vk, expected_shift)),
                "unexpected vk/shift for `{ch}`"
            );
        }
    }

    #[test]
    fn maps_linux_evdev_ydotool_and_dotool_chords() {
        let ctrl_c = parse_key_spec("Ctrl+c").unwrap();
        assert_eq!(
            format_ydotool_key_args(&ctrl_c),
            Some(vec!["29:1".into(), "46:1".into(), "46:0".into(), "29:0".into()])
        );
        assert_eq!(format_dotool_key_spec(&ctrl_c).as_deref(), Some("ctrl+c"));

        let bang = parse_key_spec("!").unwrap();
        assert_eq!(to_linux_evdev_keycode(bang.key), Some((2, true)));
        assert_eq!(
            format_ydotool_key_args(&bang),
            Some(vec!["42:1".into(), "2:1".into(), "2:0".into(), "42:0".into()])
        );
        assert_eq!(format_dotool_key_spec(&bang).as_deref(), Some("shift+1"));

        let ctrl_shift_a = parse_key_spec("Ctrl+Shift+A").unwrap();
        assert_eq!(
            format_ydotool_key_args(&ctrl_shift_a),
            Some(vec![
                "29:1".into(),
                "42:1".into(),
                "30:1".into(),
                "30:0".into(),
                "42:0".into(),
                "29:0".into(),
            ])
        );
        assert_eq!(
            format_dotool_key_spec(&ctrl_shift_a).as_deref(),
            Some("ctrl+shift+a")
        );

        let enter = parse_key_spec("Return").unwrap();
        assert_eq!(to_linux_evdev_keycode(enter.key), Some((28, false)));
        assert_eq!(format_dotool_key_spec(&enter).as_deref(), Some("enter"));
    }
}
