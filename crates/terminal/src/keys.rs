//! What is sent to the device for a key and for pasted text.
//!
//! Bytes are UTF-8 here. A session in another encoding converts typed and pasted text on its way out.

use baudfox_core::settings::{BackspaceKey, LineEnding, TerminalSettings};

use crate::terminal::Modes;

/// A key on the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'a> {
    /// A key that types something.
    Character {
        /// What the key types without any modifier: "a", "[", " ". Empty for text from an input method.
        key: &'a str,
        /// What was typed, with the layout and the modifiers taken into account, when the system says so.
        text: Option<&'a str>,
    },
    Return,
    Backspace,
    Tab,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// F1 to F20.
    Function(u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyModifiers {
    pub shift: bool,
    /// Alt, or Option on a Mac.
    pub alt: bool,
    pub control: bool,
    /// Command on a Mac, the Windows or Super key elsewhere.
    pub platform: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct KeyOptions {
    pub return_key: LineEnding,
    pub backspace_key: BackspaceKey,
    /// Alt sends Escape before the key instead of typing the layout's alternate character. Only a Mac has those:
    /// elsewhere, and for a key without one, Alt with a key that types something sends Escape either way.
    pub alt_is_meta: bool,
}

/// Whether Alt alone, without Control, gives keys another character.
const ALT_HAS_CHARACTERS: bool = cfg!(target_os = "macos");

impl KeyOptions {
    pub fn new(settings: &TerminalSettings, alt_is_meta: bool) -> Self {
        Self { return_key: settings.return_key, backspace_key: settings.backspace_key, alt_is_meta }
    }
}

/// What a key press sends to the device, or `None` when it sends nothing. Keys the app uses itself, such as
/// Shift+PageUp for scrolling, have to be taken out before.
pub fn key_bytes(key: Key, modifiers: KeyModifiers, modes: Modes, options: &KeyOptions) -> Option<Vec<u8>> {
    if modifiers.platform {
        return None;
    }
    let meta = modifiers.alt && options.alt_is_meta;
    let plain = |bytes: &[u8]| Some(if meta { [b"\x1b", bytes].concat() } else { bytes.to_vec() });
    match key {
        Key::Character { key, text } => character(key, text, modifiers, meta),
        Key::Return => plain(options.return_key.bytes()),
        Key::Backspace => plain(&[options.backspace_key.byte()]),
        Key::Tab if modifiers.shift => Some(b"\x1b[Z".to_vec()),
        Key::Tab => plain(b"\t"),
        Key::Escape => plain(b"\x1b"),
        Key::Up => Some(cursor_key('A', modifiers, modes)),
        Key::Down => Some(cursor_key('B', modifiers, modes)),
        Key::Right => Some(cursor_key('C', modifiers, modes)),
        Key::Left => Some(cursor_key('D', modifiers, modes)),
        Key::Home => Some(cursor_key('H', modifiers, modes)),
        Key::End => Some(cursor_key('F', modifiers, modes)),
        Key::Insert => Some(numbered_key(2, modifiers)),
        Key::Delete => Some(numbered_key(3, modifiers)),
        Key::PageUp => Some(numbered_key(5, modifiers)),
        Key::PageDown => Some(numbered_key(6, modifiers)),
        Key::Function(number) => function_key(number, modifiers),
    }
}

fn character(key: &str, text: Option<&str>, modifiers: KeyModifiers, meta: bool) -> Option<Vec<u8>> {
    let typed = text.filter(|text| !text.is_empty() && !text.contains(char::is_control));
    if modifiers.control {
        // AltGr arrives as Control and Alt on Windows; what it types is text.
        if let Some(typed) = typed.filter(|typed| modifiers.alt && *typed != key) {
            return Some(typed.as_bytes().to_vec());
        }
        let code = control_code(key)?;
        return Some(if meta { vec![0x1B, code] } else { vec![code] });
    }
    // A system without alternate characters reports the plain one. Sent as such it would be a stray letter.
    let has_none = |typed: &str| !ALT_HAS_CHARACTERS || typed.to_lowercase() == key.to_lowercase();
    let meta = meta || modifiers.alt && typed.is_some_and(has_none);
    if meta && !key.is_empty() {
        let key = if modifiers.shift { key.to_uppercase() } else { key.to_owned() };
        return Some([b"\x1b", key.as_bytes()].concat());
    }
    typed.map(|typed| typed.as_bytes().to_vec())
}

/// The control character a key makes with Control, digits included, as on a VT220.
fn control_code(key: &str) -> Option<u8> {
    let &[byte] = key.as_bytes() else { return None };
    match byte.to_ascii_uppercase() {
        letter @ b'A'..=b'Z' => Some(letter - b'@'),
        b' ' | b'@' | b'2' => Some(0x00),
        b'[' | b'{' | b'3' => Some(0x1B),
        b'\\' | b'|' | b'4' => Some(0x1C),
        b']' | b'}' | b'5' => Some(0x1D),
        b'^' | b'~' | b'`' | b'6' => Some(0x1E),
        b'_' | b'-' | b'/' | b'7' => Some(0x1F),
        b'?' | b'8' => Some(0x7F),
        _ => None,
    }
}

/// The number by which xterm reports modifiers, when there are any.
fn modifier_code(modifiers: KeyModifiers) -> Option<u8> {
    let code = 1 + u8::from(modifiers.shift) + 2 * u8::from(modifiers.alt) + 4 * u8::from(modifiers.control);
    (code > 1).then_some(code)
}

fn cursor_key(letter: char, modifiers: KeyModifiers, modes: Modes) -> Vec<u8> {
    match modifier_code(modifiers) {
        Some(code) => format!("\x1b[1;{code}{letter}"),
        None if modes.application_cursor => format!("\x1bO{letter}"),
        None => format!("\x1b[{letter}"),
    }
    .into_bytes()
}

fn numbered_key(number: u8, modifiers: KeyModifiers) -> Vec<u8> {
    match modifier_code(modifiers) {
        Some(code) => format!("\x1b[{number};{code}~"),
        None => format!("\x1b[{number}~"),
    }
    .into_bytes()
}

fn function_key(number: u8, modifiers: KeyModifiers) -> Option<Vec<u8>> {
    const NUMBERS: [u8; 16] = [15, 17, 18, 19, 20, 21, 23, 24, 25, 26, 28, 29, 31, 32, 33, 34];
    if let 1..=4 = number {
        let letter = char::from(b'P' + number - 1);
        let bytes = match modifier_code(modifiers) {
            Some(code) => format!("\x1b[1;{code}{letter}"),
            None => format!("\x1bO{letter}"),
        };
        return Some(bytes.into_bytes());
    }
    let index = usize::from(number).checked_sub(5)?;
    NUMBERS.get(index).map(|&number| numbered_key(number, modifiers))
}

/// What pasting text sends. Each line break, however the clipboard has it, becomes what the Return key sends.
/// When the device has asked for it, the text is put between markers that tell it from typing; Escape
/// characters are then left out, so that the text cannot end the paste itself.
pub fn paste_bytes(text: &str, modes: Modes, return_key: LineEnding) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 12);
    if modes.bracketed_paste {
        out.extend_from_slice(b"\x1b[200~");
    }
    let mut after_return = false;
    for c in text.chars() {
        match c {
            '\n' if after_return => {}
            '\r' | '\n' => out.extend_from_slice(return_key.bytes()),
            // Escape, and the single character that stands for Escape and a bracket.
            '\u{1b}' | '\u{9b}' if modes.bracketed_paste => {}
            _ => out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes()),
        }
        after_return = c == '\r';
    }
    if modes.bracketed_paste {
        out.extend_from_slice(b"\x1b[201~");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: KeyModifiers = KeyModifiers { shift: false, alt: false, control: false, platform: false };
    const SHIFT: KeyModifiers = KeyModifiers { shift: true, ..NONE };
    const ALT: KeyModifiers = KeyModifiers { alt: true, ..NONE };
    const CONTROL: KeyModifiers = KeyModifiers { control: true, ..NONE };

    fn send(key: Key, modifiers: KeyModifiers) -> Option<String> {
        with(key, modifiers, Modes::default(), KeyOptions::default())
    }

    fn with(key: Key, modifiers: KeyModifiers, modes: Modes, options: KeyOptions) -> Option<String> {
        key_bytes(key, modifiers, modes, &options).map(|bytes| String::from_utf8(bytes).unwrap())
    }

    fn typed<'a>(key: &'a str, text: &'a str) -> Key<'a> {
        Key::Character { key, text: Some(text) }
    }

    fn bare(key: &str) -> Key<'_> {
        Key::Character { key, text: None }
    }

    #[test]
    fn text_is_sent_as_typed() {
        assert_eq!(send(typed("a", "A"), SHIFT).as_deref(), Some("A"));
        assert_eq!(send(typed("", "端末"), NONE).as_deref(), Some("端末"));
        assert_eq!(send(typed("", "端末"), ALT).as_deref(), Some("端末"));
        assert_eq!(send(bare("a"), NONE), None);
    }

    #[test]
    fn alt_types_an_alternate_character_and_never_the_plain_one() {
        let shifted = KeyModifiers { shift: true, ..ALT };
        assert_eq!(send(typed("b", "b"), ALT).as_deref(), Some("\x1bb"));
        assert_eq!(send(typed("b", "B"), shifted).as_deref(), Some("\x1bB"));
        assert_eq!(send(typed(".", "."), ALT).as_deref(), Some("\x1b."));
        // A dead key has typed nothing yet.
        assert_eq!(send(bare("e"), ALT), None);
        let expected = if cfg!(target_os = "macos") { "ß" } else { "\x1bs" };
        assert_eq!(send(typed("s", "ß"), ALT).as_deref(), Some(expected));
    }

    #[test]
    fn return_and_backspace_follow_the_settings() {
        let options = KeyOptions { return_key: LineEnding::Crlf, backspace_key: BackspaceKey::Bs, alt_is_meta: true };
        assert_eq!(send(Key::Return, NONE).as_deref(), Some("\r"));
        assert_eq!(send(Key::Backspace, NONE).as_deref(), Some("\x7f"));
        assert_eq!(with(Key::Return, NONE, Modes::default(), options).as_deref(), Some("\r\n"));
        assert_eq!(with(Key::Backspace, NONE, Modes::default(), options).as_deref(), Some("\x08"));
        assert_eq!(with(Key::Backspace, ALT, Modes::default(), options).as_deref(), Some("\x1b\x08"));
    }

    #[test]
    fn control_makes_control_characters_whatever_the_return_key_sends() {
        let options = KeyOptions { return_key: LineEnding::Crlf, ..KeyOptions::default() };
        for (key, code) in [("c", "\x03"), ("j", "\n"), ("m", "\r"), ("[", "\x1b"), (" ", "\0"), ("_", "\x1f")] {
            assert_eq!(with(bare(key), CONTROL, Modes::default(), options).as_deref(), Some(code), "{key}");
        }
        assert_eq!(send(bare("é"), CONTROL), None);
        assert_eq!(send(bare(";"), CONTROL), None);
    }

    #[test]
    fn alt_gr_types_and_alt_as_meta_prefixes_escape() {
        let alt_gr = KeyModifiers { alt: true, control: true, ..NONE };
        let meta = KeyOptions { alt_is_meta: true, ..KeyOptions::default() };
        assert_eq!(with(typed("q", "@"), alt_gr, Modes::default(), meta).as_deref(), Some("@"));
        assert_eq!(with(typed("b", "∫"), ALT, Modes::default(), meta).as_deref(), Some("\x1bb"));
        assert_eq!(with(bare("c"), alt_gr, Modes::default(), meta).as_deref(), Some("\x1b\x03"));
        let shifted = KeyModifiers { shift: true, ..ALT };
        assert_eq!(with(typed("b", "ı"), shifted, Modes::default(), meta).as_deref(), Some("\x1bB"));
    }

    #[test]
    fn cursor_keys_have_application_and_modified_forms() {
        let application = Modes { application_cursor: true, ..Modes::default() };
        let options = KeyOptions::default();
        assert_eq!(send(Key::Up, NONE).as_deref(), Some("\x1b[A"));
        assert_eq!(with(Key::Up, NONE, application, options).as_deref(), Some("\x1bOA"));
        assert_eq!(with(Key::End, NONE, application, options).as_deref(), Some("\x1bOF"));
        assert_eq!(with(Key::Left, CONTROL, application, options).as_deref(), Some("\x1b[1;5D"));
        assert_eq!(send(Key::Home, SHIFT).as_deref(), Some("\x1b[1;2H"));
        assert_eq!(send(Key::PageDown, ALT).as_deref(), Some("\x1b[6;3~"));
        assert_eq!(send(Key::Tab, SHIFT).as_deref(), Some("\x1b[Z"));
    }

    #[test]
    fn function_keys_send_what_xterm_does() {
        let expected = ["\x1bOP", "\x1bOS", "\x1b[15~", "\x1b[17~", "\x1b[21~", "\x1b[23~", "\x1b[24~"];
        for (number, bytes) in [1, 4, 5, 6, 10, 11, 12].into_iter().zip(expected) {
            assert_eq!(send(Key::Function(number), NONE).as_deref(), Some(bytes), "F{number}");
        }
        assert_eq!(send(Key::Function(2), SHIFT).as_deref(), Some("\x1b[1;2Q"));
        assert_eq!(send(Key::Function(12), CONTROL).as_deref(), Some("\x1b[24;5~"));
        assert_eq!(send(Key::Function(0), NONE), None);
        assert_eq!(send(Key::Function(255), NONE), None);
    }

    #[test]
    fn keys_with_the_platform_modifier_belong_to_the_app() {
        let command = KeyModifiers { platform: true, ..NONE };
        assert_eq!(send(typed("c", "c"), command), None);
        assert_eq!(send(Key::Up, command), None);
    }

    #[test]
    fn pasted_lines_end_like_typed_ones() {
        let modes = Modes::default();
        assert_eq!(paste_bytes("a\nb\r\nc\rd\n\n", modes, LineEnding::Cr), b"a\rb\rc\rd\r\r");
        assert_eq!(paste_bytes("a\r\nb", modes, LineEnding::Crlf), b"a\r\nb");
        assert_eq!(paste_bytes("\x1b[A", modes, LineEnding::Cr), b"\x1b[A");
    }

    #[test]
    fn a_bracketed_paste_cannot_be_ended_by_its_text() {
        let modes = Modes { bracketed_paste: true, ..Modes::default() };
        let bytes = paste_bytes("a\n\x1b[201~b\u{9b}201~", modes, LineEnding::Cr);
        assert_eq!(bytes, b"\x1b[200~a\r[201~b201~\x1b[201~");
    }
}
