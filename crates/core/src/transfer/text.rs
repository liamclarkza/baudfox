//! Sending a file as lines of text, or as it is.

use std::borrow::Cow;
use std::time::{Duration, Instant};

use serde::{Deserialize, Deserializer, Serialize};

use super::{Reporter, TransferChannel, TransferError, TransferFile, lenient, lenient_or};
use crate::settings::{LineEnding, TextEncoding, TextPacing};

/// Longest wait for an echo before the next line is sent anyway.
const ECHO_TIMEOUT: Duration = Duration::from_secs(2);

/// Silence after an echoed line ending that means the device is ready, its prompt printed.
const ECHO_QUIET: Duration = Duration::from_millis(50);

const RAW_CHUNK: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TextSendOptions {
    /// What each line ends with, whatever it ends with in the file.
    #[serde(deserialize_with = "lenient")]
    pub line_ending: LineEnding,
    #[serde(deserialize_with = "lenient_pacing")]
    pub pacing: TextPacing,
    /// A character the encoding cannot hold is sent as "?".
    #[serde(deserialize_with = "lenient")]
    pub encoding: TextEncoding,
}

impl Default for TextSendOptions {
    fn default() -> Self {
        Self { line_ending: LineEnding::Cr, pacing: TextPacing::WaitForEcho, encoding: TextEncoding::Utf8 }
    }
}

fn lenient_pacing<'de, D: Deserializer<'de>>(deserializer: D) -> Result<TextPacing, D::Error> {
    lenient_or(deserializer, TextSendOptions::default().pacing)
}

/// Sends files line by line. When waiting for the echo, a line is sent once the device has echoed the one
/// before and gone quiet, or after `ECHO_TIMEOUT`.
pub(super) fn send(
    files: &[TransferFile],
    options: TextSendOptions,
    channel: &TransferChannel,
    reporter: &mut Reporter,
) -> Result<(), TransferError> {
    for (index, file) in files.iter().enumerate() {
        let text = decode(&file.data);
        let lines = split_lines(&text);
        reporter.begin_file(index, &file.name, Some(lines.len() as u64), "Sending lines");
        for (number, line) in lines.iter().enumerate() {
            channel.discard_input();
            let mut bytes = encode(line, options.encoding);
            bytes.extend(options.line_ending.bytes());
            channel.write(&bytes)?;
            if options.pacing == TextPacing::WaitForEcho {
                wait_for_echo(channel)?;
            }
            reporter.at(number + 1);
        }
        reporter.completed += file.size();
    }
    Ok(())
}

fn wait_for_echo(channel: &TransferChannel) -> Result<(), TransferError> {
    let deadline = channel.deadline(ECHO_TIMEOUT);
    let mut echoed = false;
    while Instant::now() < deadline {
        let wait = if echoed { deadline.min(channel.deadline(ECHO_QUIET)) } else { deadline };
        match channel.read_byte_by(wait)? {
            Some(b'\r' | b'\n') => echoed = true,
            Some(_) => {}
            None => break,
        }
    }
    Ok(())
}

/// Sends files unchanged.
pub(super) fn send_raw(
    files: &[TransferFile],
    channel: &TransferChannel,
    reporter: &mut Reporter,
) -> Result<(), TransferError> {
    for (index, file) in files.iter().enumerate() {
        reporter.begin_file(index, &file.name, Some(file.size()), "Sending");
        let mut sent = 0;
        for chunk in file.data.chunks(RAW_CHUNK) {
            channel.write(chunk)?;
            channel.discard_input();
            sent += chunk.len();
            reporter.at(sent);
        }
        reporter.completed += file.size();
    }
    Ok(())
}

/// The text of a file: UTF-8, or ISO Latin-1 when it is not valid UTF-8. A byte order mark is not part of it.
fn decode(data: &[u8]) -> Cow<'_, str> {
    let data = data.strip_prefix("\u{FEFF}".as_bytes()).unwrap_or(data);
    match std::str::from_utf8(data) {
        Ok(text) => Cow::Borrowed(text),
        Err(_) => Cow::Owned(data.iter().copied().map(char::from).collect()),
    }
}

/// Splits at CR LF, CR or LF. A line ending at the very end does not start another line.
fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut rest = text;
    while let Some(end) = rest.find(['\r', '\n']) {
        lines.push(&rest[..end]);
        let ending = if rest[end..].starts_with("\r\n") { 2 } else { 1 };
        rest = &rest[end + ending..];
    }
    if !rest.is_empty() {
        lines.push(rest);
    }
    lines
}

fn encode(text: &str, encoding: TextEncoding) -> Vec<u8> {
    let last = match encoding {
        TextEncoding::Utf8 => return text.as_bytes().to_vec(),
        TextEncoding::Ascii => '\u{7F}',
        TextEncoding::Latin1 => '\u{FF}',
    };
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    for c in text.chars() {
        // Text from a Mac can spell "é" as "e" and an accent. The two are one character.
        match out.last_mut() {
            Some(base) if matches!(c, '\u{300}'..='\u{36F}') => *base = compose(*base, c).unwrap_or('\u{FFFD}'),
            _ => out.push(c),
        }
    }
    out.into_iter().map(|c| if c <= last { c as u8 } else { b'?' }).collect()
}

/// The Latin-1 letter made of `base` and a combining accent.
fn compose(base: char, accent: char) -> Option<char> {
    let (bases, letters) = match accent {
        '\u{300}' => ("AEIOUaeiou", "ÀÈÌÒÙàèìòù"),
        '\u{301}' => ("AEIOUYaeiouy", "ÁÉÍÓÚÝáéíóúý"),
        '\u{302}' => ("AEIOUaeiou", "ÂÊÎÔÛâêîôû"),
        '\u{303}' => ("ANOano", "ÃÑÕãñõ"),
        '\u{308}' => ("AEIOUaeiouy", "ÄËÏÖÜäëïöüÿ"),
        '\u{30A}' => ("Aa", "Åå"),
        '\u{327}' => ("Cc", "Çç"),
        _ => return None,
    };
    letters.chars().nth(bases.find(base)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_end_at_any_line_ending() {
        assert_eq!(split_lines("a\r\nb\nc\rd"), ["a", "b", "c", "d"]);
        assert_eq!(split_lines("a\n\nb\n"), ["a", "", "b"]);
        assert_eq!(split_lines("\r\r\n"), ["", ""]);
        assert!(split_lines("").is_empty());
    }

    #[test]
    fn characters_the_encoding_cannot_hold_become_question_marks() {
        assert_eq!(encode("é€ok", TextEncoding::Utf8), "é€ok".as_bytes());
        assert_eq!(encode("é€ok", TextEncoding::Ascii), b"??ok");
        assert_eq!(encode("é€ok", TextEncoding::Latin1), b"\xE9?ok");
        // The same letter in two parts, and one that Latin-1 does not have.
        assert_eq!(encode("e\u{301}y\u{308}g\u{306}.", TextEncoding::Latin1), b"\xE9\xFF?.");
        assert_eq!(encode("e\u{301}", TextEncoding::Ascii), b"?");
    }

    #[test]
    fn files_that_are_not_utf_8_are_read_as_latin_1() {
        assert_eq!(decode(b"\xEF\xBB\xBFset x"), "set x");
        assert_eq!(decode(b"caf\xE9"), "café");
    }
}
