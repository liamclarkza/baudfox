//! Text and bytes on their way to the device: what is typed in the send bar, pasted, or encoded,
//! and how bytes are written out in the hex pane.

use std::borrow::Cow;
use std::fmt;
use std::ops::Range;

use icu_normalizer::ComposingNormalizerBorrowed;

use crate::settings::TextEncoding;

// MARK: Send bar

/// Why input in the send bar cannot be sent. The text names the part that is wrong.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("Unknown escape {0} (type \\\\ for a backslash)")]
    UnknownEscape(String),
    #[error("{0} needs two hex digits, as in \\x1B")]
    HexEscape(String),
    #[error("{0} needs three digits, from \\d000 to \\d255")]
    DecimalEscape(String),
    #[error("\u{201C}{0}\u{201D} is not hex")]
    NotHex(String),
}

/// A part of the send bar's input to colour.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// Bytes of the input, always at character boundaries.
    pub range: Range<usize>,
    /// False for what cannot be sent.
    pub valid: bool,
}

/// Reads the send bar: hex bytes, or text with escapes in which plain characters are sent in `encoding`.
/// A leading `0x` in text is just text.
pub fn parse(input: &str, hex: bool, encoding: TextEncoding) -> Result<Vec<u8>, SendError> {
    if hex { parse_hex(input) } else { parse_text(input, encoding) }
}

/// The parts to colour in the same input: escapes in text, and everything that is not hex in hex mode.
pub fn highlight(input: &str, hex: bool) -> Vec<Token> {
    if hex {
        return not_hex(input).into_iter().map(|range| Token { range, valid: false }).collect();
    }
    let escapes = pieces(input).into_iter().filter(|(_, piece)| !matches!(piece, Piece::Text));
    escapes.map(|(range, piece)| Token { range, valid: matches!(piece, Piece::Byte(_)) }).collect()
}

enum Piece {
    Text,
    Byte(u8),
    Wrong(SendError),
}

/// Text with escapes: `\r \n \t \e \0 \xHH \dNNN \\ \^`, and `^C` for control characters.
fn parse_text(input: &str, encoding: TextEncoding) -> Result<Vec<u8>, SendError> {
    let mut out = Vec::new();
    for (range, piece) in pieces(input) {
        match piece {
            Piece::Text => out.extend(encode(&input[range], encoding)),
            Piece::Byte(byte) => out.push(byte),
            Piece::Wrong(error) => return Err(error),
        }
    }
    Ok(out)
}

/// Splits text input into escapes and the text between them.
fn pieces(input: &str) -> Vec<(Range<usize>, Piece)> {
    let mut pieces = Vec::new();
    let mut text_start = 0;
    let mut at = 0;
    while let Some(c) = input[at..].chars().next() {
        let Some((length, piece)) = escape(&input[at..]) else {
            at += c.len_utf8();
            continue;
        };
        if text_start < at {
            pieces.push((text_start..at, Piece::Text));
        }
        pieces.push((at..at + length, piece));
        at += length;
        text_start = at;
    }
    if text_start < at {
        pieces.push((text_start..at, Piece::Text));
    }
    pieces
}

/// The escape that `rest` starts with and its length, or `None` when it starts with text.
fn escape(rest: &str) -> Option<(usize, Piece)> {
    let mut chars = rest.chars();
    let first = chars.next()?;
    // A `\` or `^` at the very end is sent as it is.
    let second = chars.next()?;
    let length = first.len_utf8() + second.len_utf8();
    if first == '^' {
        return control(second).map(|byte| (length, Piece::Byte(byte)));
    }
    if first != '\\' {
        return None;
    }
    let byte = match second {
        'n' => b'\n',
        'r' => b'\r',
        't' => b'\t',
        'e' => 0x1B,
        '0' => 0x00,
        '\\' | '^' => second as u8,
        'x' | 'X' => return Some(number(rest, 2, 16, SendError::HexEscape)),
        'd' | 'D' => return Some(number(rest, 3, 10, SendError::DecimalEscape)),
        _ => return Some((length, Piece::Wrong(SendError::UnknownEscape(rest[..length].to_owned())))),
    };
    Some((length, Piece::Byte(byte)))
}

/// `\x` or `\d` and exactly `count` digits.
fn number(rest: &str, count: usize, radix: u32, error: fn(String) -> SendError) -> (usize, Piece) {
    let text: String = rest.chars().take(2 + count).collect();
    let digits = &text[2..];
    let complete = digits.len() == count && digits.chars().all(|c| c.is_digit(radix));
    let value = complete.then(|| u8::from_str_radix(digits, radix).ok()).flatten();
    (text.len(), value.map_or_else(|| Piece::Wrong(error(text.clone())), Piece::Byte))
}

/// `^@` to `^_` are 0x00 to 0x1F, and `^?` is 0x7F.
fn control(c: char) -> Option<u8> {
    match c.to_ascii_uppercase() {
        '?' => Some(0x7F),
        upper @ '@'..='_' => Some(upper as u8 - b'@'),
        _ => None,
    }
}

/// Pairs of hex digits. Spaces, commas, colons, dashes and `0x` separate them and may be left out; a group
/// with an odd number of digits starts with a single one.
fn parse_hex(input: &str) -> Result<Vec<u8>, SendError> {
    if let Some(range) = not_hex(input).into_iter().next() {
        return Err(SendError::NotHex(input[range].to_owned()));
    }
    let separated = input.replace("0x", " ").replace("0X", " ");
    let mut out = Vec::new();
    for group in separated.split(is_separator) {
        let digits: Vec<u8> = group.chars().filter_map(|c| c.to_digit(16)).map(|d| d as u8).collect();
        let (single, pairs) = digits.split_at(digits.len() % 2);
        out.extend(single);
        out.extend(pairs.as_chunks().0.iter().map(|[high, low]| high << 4 | low));
    }
    Ok(out)
}

/// The stretches of hex input that are neither digits, separators nor `0x`.
fn not_hex(input: &str) -> Vec<Range<usize>> {
    let mut wrong: Vec<Range<usize>> = Vec::new();
    let mut at = 0;
    while let Some(c) = input[at..].chars().next() {
        let end = at + c.len_utf8();
        if input[at..].starts_with("0x") || input[at..].starts_with("0X") {
            at += 2;
            continue;
        }
        if !c.is_ascii_hexdigit() && !is_separator(c) {
            match wrong.last_mut() {
                Some(last) if last.end == at => last.end = end,
                _ => wrong.push(at..end),
            }
        }
        at = end;
    }
    wrong
}

fn is_separator(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ':' | '-')
}

// MARK: Encoding

/// Text as the bytes to send. A character that ASCII or Latin-1 cannot hold becomes `?`.
pub fn encode(text: &str, encoding: TextEncoding) -> Vec<u8> {
    let last = match encoding {
        TextEncoding::Utf8 => return text.as_bytes().to_vec(),
        TextEncoding::Ascii => '\u{7F}',
        TextEncoding::Latin1 => '\u{FF}',
    };
    // Composed first, so that an "é" made of an "e" and an accent still fits in one byte.
    let composed = ComposingNormalizerBorrowed::new_nfc().normalize(text);
    composed.chars().map(|c| if c <= last { c as u8 } else { b'?' }).collect()
}

/// Re-encodes what the terminal produced for keys and pastes, which is UTF-8. Anything that is not UTF-8 text
/// is returned as it is.
pub fn transcode(bytes: &[u8], encoding: TextEncoding) -> Cow<'_, [u8]> {
    match std::str::from_utf8(bytes) {
        Ok(text) if encoding != TextEncoding::Utf8 && !text.is_ascii() => Cow::Owned(encode(text, encoding)),
        _ => Cow::Borrowed(bytes),
    }
}

/// Turns the line breaks of pasted text, LF or CRLF, into the CR that the Return key produces, so that a pasted
/// line is ended the same way as a typed one. Only for pastes: Ctrl-J must still send LF.
pub fn paste_line_breaks(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut after_cr = false;
    for &byte in bytes {
        match byte {
            b'\n' if after_cr => {}
            b'\n' => out.push(b'\r'),
            _ => out.push(byte),
        }
        after_cr = byte == b'\r';
    }
    out
}

// MARK: Hex dump

/// One row of a hex dump. As text: `0000  48 65 6C 6C 6F           |Hello|`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HexRow {
    /// Where the row starts, as at least four hex digits.
    pub offset: String,
    /// The bytes, padded with spaces to the width of a full row.
    pub hex: String,
    /// The same bytes as characters, with a dot for what is not printable ASCII.
    pub text: String,
}

impl fmt::Display for HexRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}  {}  |{}|", self.offset, self.hex, self.text)
    }
}

/// Lays bytes out in rows of `per_row`.
pub fn hex_dump(bytes: &[u8], per_row: usize) -> Vec<HexRow> {
    let per_row = per_row.max(1);
    let rows = bytes.chunks(per_row).enumerate();
    rows.map(|(index, row)| HexRow {
        offset: format!("{:04X}", index * per_row),
        hex: format!("{:width$}", hex_string(row), width = per_row * 3 - 1),
        text: row.iter().map(|&b| if matches!(b, 0x20..=0x7E) { char::from(b) } else { '.' }).collect(),
    })
    .collect()
}

/// How many bytes fit in a row of `columns` characters laid out as offset, hex and text with two spaces between:
/// 8, 16, 24 or 32.
pub fn hex_bytes_per_row(columns: usize) -> usize {
    let fitting = columns.saturating_sub(7) / 4;
    (fitting - fitting % 8).clamp(8, 32)
}

/// For example "48 65 6C".
pub fn hex_string(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(input: &str) -> Result<Vec<u8>, SendError> {
        parse(input, false, TextEncoding::Utf8)
    }

    fn hex(input: &str) -> Result<Vec<u8>, SendError> {
        parse(input, true, TextEncoding::Utf8)
    }

    fn tokens(input: &str) -> Vec<(&str, bool)> {
        highlight(input, false).into_iter().map(|t| (&input[t.range], t.valid)).collect()
    }

    #[test]
    fn escapes_become_the_bytes_they_name() {
        assert_eq!(text(r"AT\r\n").unwrap(), b"AT\r\n");
        assert_eq!(text(r"\t\e[0m\0").unwrap(), b"\t\x1b[0m\0");
        assert_eq!(text(r"\x03\d027\d255\xfF").unwrap(), [0x03, 27, 0xFF, 0xFF]);
        assert_eq!(text(r"a\\b\^C").unwrap(), b"a\\b^C");
        assert_eq!(text("^C^c^@^_^?").unwrap(), [3, 3, 0, 0x1F, 0x7F]);
    }

    #[test]
    fn what_is_not_an_escape_is_sent_as_typed() {
        assert_eq!(text("2^3 0x01").unwrap(), b"2^3 0x01");
        assert_eq!(text(r"ab\").unwrap(), b"ab\\");
        assert_eq!(text("ab^").unwrap(), b"ab^");
        assert_eq!(tokens(r"ab\"), []);
        assert_eq!(text("").unwrap(), b"");
    }

    #[test]
    fn errors_name_the_escape() {
        assert_eq!(text(r"a\qb").unwrap_err().to_string(), r"Unknown escape \q (type \\ for a backslash)");
        assert_eq!(text(r"\x4").unwrap_err().to_string(), r"\x4 needs two hex digits, as in \x1B");
        assert_eq!(text(r"\d300").unwrap_err().to_string(), r"\d300 needs three digits, from \d000 to \d255");
        assert_eq!(text(r"\é").unwrap_err(), SendError::UnknownEscape(r"\é".into()));
    }

    #[test]
    fn numbers_take_plain_digits_only_and_highlighting_agrees() {
        for wrong in [r"\d-12", r"\d+12", r"\d256", r"\d１２３", r"\x+f", r"\x-1", r"\xＦＦ", r"\xé", r"\x", r"\d1"]
        {
            assert!(text(wrong).is_err(), "{wrong}");
            assert_eq!(tokens(wrong), [(wrong, false)]);
        }
    }

    #[test]
    fn highlighting_finds_every_escape() {
        assert_eq!(tokens(r"é\x1Bb^C"), [(r"\x1B", true), ("^C", true)]);
        assert_eq!(tokens(r"\\ \q \xZ"), [(r"\\", true), (r"\q", false), (r"\xZ", false)]);
        assert_eq!(tokens(r"\d300 \d065"), [(r"\d300", false), (r"\d065", true)]);
    }

    #[test]
    fn hex_takes_the_usual_separators() {
        for input in ["01 02 ff", "0102FF", "0x01, 0x02, 0xFF", "0x010x020xff", "01:02-FF", " 1,2\tff "] {
            assert_eq!(hex(input).unwrap(), [1, 2, 0xFF], "{input}");
        }
        assert_eq!(hex("0X1 2 123").unwrap(), [1, 2, 1, 0x23]);
        assert!(hex(" 0x ").unwrap().is_empty());
    }

    #[test]
    fn hex_errors_and_highlighting_name_what_is_not_hex() {
        assert_eq!(hex("0x01 zz 02 q").unwrap_err().to_string(), "\u{201C}zz\u{201D} is not hex");
        let ranges: Vec<_> = highlight("0x01 zz 02 q", true).into_iter().map(|t| (t.range, t.valid)).collect();
        assert_eq!(ranges, [(5..7, false), (11..12, false)]);
        assert!(hex("+f").is_err());
        assert_eq!(hex("01 １２").unwrap_err(), SendError::NotHex("１２".into()));
    }

    #[test]
    fn the_encoding_applies_to_text_but_not_to_escapes() {
        let latin1 = parse(r"é\xC3\xA9\d233^C€", false, TextEncoding::Latin1).unwrap();
        assert_eq!(latin1, [0xE9, 0xC3, 0xA9, 0xE9, 0x03, b'?']);
        assert_eq!(parse(r"é\xE9", false, TextEncoding::Ascii).unwrap(), [b'?', 0xE9]);
        assert_eq!(text(r"é\xE9").unwrap(), [0xC3, 0xA9, 0xE9]);
    }

    #[test]
    fn a_character_the_encoding_cannot_hold_becomes_a_question_mark() {
        assert_eq!(encode("café ÿ", TextEncoding::Latin1), b"caf\xe9 \xff");
        assert_eq!(encode("5 € → ok", TextEncoding::Latin1), b"5 ? ? ok");
        assert_eq!(encode("café\u{7F}\u{80}", TextEncoding::Ascii), b"caf?\x7f?");
    }

    #[test]
    fn a_decomposed_character_counts_as_one_except_in_utf8() {
        assert_eq!(encode("e\u{301}", TextEncoding::Latin1), [0xE9]);
        assert_eq!(encode("e\u{301}", TextEncoding::Ascii), b"?");
        assert_eq!(encode("e\u{301}", TextEncoding::Utf8), [0x65, 0xCC, 0x81]);
    }

    #[test]
    fn transcoding_leaves_keys_and_binary_alone() {
        assert_eq!(*transcode("é".as_bytes(), TextEncoding::Latin1), [0xE9]);
        assert_eq!(*transcode("é".as_bytes(), TextEncoding::Utf8), [0xC3, 0xA9]);
        assert_eq!(*transcode(b"\x1b[A\n\x7f", TextEncoding::Latin1), *b"\x1b[A\n\x7f");
        assert_eq!(*transcode(b"A\xff\xc3", TextEncoding::Latin1), *b"A\xff\xc3");
    }

    #[test]
    fn pasted_line_breaks_become_cr_and_empty_lines_stay() {
        for (pasted, sent) in [
            ("AT\nATI\n", "AT\rATI\r"),
            ("AT\r\nATI\r\n", "AT\rATI\r"),
            ("a\rb", "a\rb"),
            ("a\n\nb", "a\r\rb"),
            ("a\r\n\r\nb", "a\r\rb"),
            ("a\n\r\nb", "a\r\rb"),
        ] {
            assert_eq!(paste_line_breaks(pasted.as_bytes()), sent.as_bytes(), "{pasted:?}");
        }
    }

    #[test]
    fn a_dump_lines_up_its_last_row() {
        let rows = hex_dump(b"Hello, world!\n\0ABC", 8);
        assert_eq!(rows[0].to_string(), "0000  48 65 6C 6C 6F 2C 20 77  |Hello, w|");
        assert_eq!(rows[1].text, "orld!..A");
        assert_eq!(rows[2].to_string(), "0010  42 43                    |BC|");
        assert!(hex_dump(b"", 8).is_empty());
    }

    #[test]
    fn rows_widen_with_the_pane_in_steps_of_8() {
        assert_eq!([0, 38, 70, 71, 103, 135, 500].map(hex_bytes_per_row), [8, 8, 8, 16, 24, 32, 32]);
    }
}
