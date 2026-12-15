//! Session logs: what the device sent, as readable text or byte for byte, written by a thread of their own.

use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};

use crate::rx::{EscapeParser, Step, TimestampFormatter, local};
use crate::settings::{Choice, TextEncoding};

/// The file name used when none is set.
pub const DEFAULT_FILE_NAME: &str = "{date} {time} {device}.log";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LogFormat {
    /// What the device printed, as UTF-8 without escape sequences.
    #[default]
    Text,
    /// Every received byte and nothing else.
    Raw,
}

impl Choice for LogFormat {
    const ALL: &'static [Self] = &[Self::Text, Self::Raw];

    fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Raw => "Raw bytes",
        }
    }
}

/// How a text log is written. Means nothing to a raw one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextLogOptions {
    pub timestamps: TimestampFormatter,
    /// The terminal's setting: a CR without a LF ends the line. Otherwise what follows it replaces the line.
    pub cr_as_crlf: bool,
    /// What the device sends, to be converted to UTF-8.
    pub encoding: TextEncoding,
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum LogError {
    #[error("{} could not be opened: {source}", path.display())]
    Open { path: PathBuf, source: Arc<io::Error> },
    #[error("{} could not be written: {source}", path.display())]
    Write { path: PathBuf, source: Arc<io::Error> },
}

// MARK: Logger

enum Message {
    Received(Vec<u8>, SystemTime),
    Note(String),
    Pause(bool),
    Options(TextLogOptions),
    Close,
}

/// Writes a log file. Every method may be called from any thread, and all but `start` and `close` return at once.
///
/// What is received reaches the file within about a second; in a text log, once its line is complete.
/// Dropping a logger finishes the file in the background. Call `close` to wait for that, as before quitting.
pub struct SessionLogger {
    path: PathBuf,
    format: LogFormat,
    messages: Sender<Message>,
    writer: Mutex<Option<JoinHandle<()>>>,
    /// Outside the mutex, which `close` holds while it waits.
    writer_id: ThreadId,
    failure: Arc<OnceLock<LogError>>,
}

impl SessionLogger {
    /// Opens the log, creating its folder when needed. A file that exists is added to at its end, never replaced.
    /// Blocks while the file is opened.
    ///
    /// `on_error` is called at most once, from the writing thread, when the file can no longer be written (a full
    /// disk, a drive that went away). Logging has stopped by then and later calls do nothing. It may call the
    /// logger, `close` included. It may run while another thread is inside `close`, so it must not wait for that
    /// thread.
    pub fn start(
        path: impl Into<PathBuf>,
        format: LogFormat,
        options: TextLogOptions,
        on_error: impl FnOnce(LogError) + Send + 'static,
    ) -> Result<Self, LogError> {
        let path = path.into();
        let opened = open(&path).and_then(|file| Self::with_file(path.clone(), file, format, options, on_error));
        opened.map_err(|source| LogError::Open { path, source: Arc::new(source) })
    }

    fn with_file(
        path: PathBuf,
        file: File,
        format: LogFormat,
        options: TextLogOptions,
        on_error: impl FnOnce(LogError) + Send + 'static,
    ) -> io::Result<Self> {
        let failure = Arc::new(OnceLock::new());
        let (messages, received) = mpsc::channel();
        let writer = Writer { file, format, text: LogText::new(options), paused: false, unwritten: Vec::new() };
        let thread = std::thread::Builder::new().name("log".into()).spawn({
            let (path, failure) = (path.clone(), failure.clone());
            move || {
                if let Err(error) = writer.run(&received) {
                    let error = LogError::Write { path, source: Arc::new(error) };
                    // Nobody else sets it, and this thread ends here.
                    let _ = failure.set(error.clone());
                    on_error(error);
                }
            }
        });
        let thread = thread?;
        let writer_id = thread.thread().id();
        Ok(Self { path, format, messages, writer: Mutex::new(Some(thread)), writer_id, failure })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn format(&self) -> LogFormat {
        self.format
    }

    /// Why logging stopped by itself, if it did. After `close` this is final.
    pub fn failure(&self) -> Option<&LogError> {
        self.failure.get()
    }

    /// Records one read, which arrived at `at`.
    pub fn received(&self, bytes: Vec<u8>, at: SystemTime) {
        self.send(Message::Received(bytes, at));
    }

    /// Adds a line from the app, such as "connected". Left out of raw logs, which hold only the device's bytes,
    /// and while paused. Ends an unfinished line first, as `RxProcessor::force_line_break` does on the screen.
    pub fn note(&self, text: impl Into<String>) {
        self.send(Message::Note(text.into()));
    }

    /// While paused, what is received is not logged. The file stays open. Setting what is already set changes
    /// nothing.
    pub fn set_paused(&self, paused: bool) {
        self.send(Message::Pause(paused));
    }

    /// Changes how later lines are written, to keep the log in step with the screen.
    ///
    /// A log that stays open across connections needs this after each connect, with the new origin, and wherever
    /// `RxProcessor::reset_timestamps` is called: another origin also starts delta timestamps again.
    pub fn set_options(&self, options: TextLogOptions) {
        self.send(Message::Options(options));
    }

    /// Finishes the file. Blocks until everything logged before is written, or has failed to be. Later calls on this
    /// logger do nothing. Returns at once when called from `on_error`, where the file is already given up.
    pub fn close(&self) {
        // The writing thread would wait for itself, or for another `close` that waits for it.
        if std::thread::current().id() == self.writer_id {
            return;
        }
        self.send(Message::Close);
        let mut writer = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(thread) = writer.take() {
            let _ = thread.join();
        }
    }

    fn send(&self, message: Message) {
        // Fails once the log is closed or has stopped, when there is nothing left to do.
        let _ = self.messages.send(message);
    }
}

fn open(path: &Path) -> io::Result<File> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    OpenOptions::new().append(true).create(true).open(path)
}

/// Waits for a file to be on the disk. A full network drive or a disk that fails or is gone may only show now.
/// Some file systems cannot do this at all, which is no failure: the data is written.
pub(crate) fn sync(file: &File) -> io::Result<()> {
    file.sync_all().or_else(|error| if means_no_sync(&error) { Ok(()) } else { Err(error) })
}

/// Whether an error says that the file system has no such operation, and nothing about the data.
fn means_no_sync(error: &io::Error) -> bool {
    /// ERROR_INVALID_FUNCTION and ERROR_NOT_SUPPORTED, which have no `ErrorKind`.
    #[cfg(windows)]
    const CODES: &[i32] = &[1, 50];
    /// ENOTTY, which has no `ErrorKind`.
    #[cfg(not(windows))]
    const CODES: &[i32] = &[25];

    matches!(error.kind(), io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput)
        || error.raw_os_error().is_some_and(|code| CODES.contains(&code))
}

struct Writer {
    file: File,
    format: LogFormat,
    text: LogText,
    paused: bool,
    unwritten: Vec<u8>,
}

impl Writer {
    const FLUSH_INTERVAL: Duration = Duration::from_secs(1);
    const FLUSH_SIZE: usize = 64 << 10;

    /// Writes until the log is closed or its logger dropped.
    fn run(mut self, messages: &Receiver<Message>) -> io::Result<()> {
        let mut flush_at: Option<Instant> = None;
        loop {
            let message = match flush_at {
                None => messages.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(time) => messages.recv_timeout(time.saturating_duration_since(Instant::now())),
            };
            match message {
                Ok(Message::Close) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(message) => self.handle(message),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let due = flush_at.is_some_and(|time| time <= Instant::now());
            if due || self.unwritten.len() >= Self::FLUSH_SIZE {
                self.flush()?;
                flush_at = None;
            } else if flush_at.is_none() && !self.unwritten.is_empty() {
                flush_at = Some(Instant::now() + Self::FLUSH_INTERVAL);
            }
        }
        self.text.finish_line(&mut self.unwritten);
        self.flush()?;
        sync(&self.file)
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Received(..) | Message::Note(_) if self.paused => {}
            Message::Received(bytes, at) => match self.format {
                LogFormat::Raw => self.unwritten.extend(bytes),
                LogFormat::Text => self.text.process(&bytes, at, &mut self.unwritten),
            },
            Message::Note(note) => {
                if self.format == LogFormat::Text {
                    self.text.finish_line(&mut self.unwritten);
                    self.unwritten.extend(format!("--- {note} ---\n").bytes());
                }
            }
            Message::Pause(paused) if paused == self.paused => {}
            Message::Pause(paused) => {
                // What comes after the pause does not continue the line from before it.
                self.text.finish_line(&mut self.unwritten);
                self.paused = paused;
            }
            Message::Options(options) => self.text.set_options(options),
            Message::Close => {}
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.write_all(&self.unwritten)?;
        self.unwritten.clear();
        Ok(())
    }
}

// MARK: Text

/// One character of a line, as UTF-8 or as whatever byte the device sent instead.
#[derive(Clone, Copy)]
struct Cell {
    bytes: [u8; 4],
    length: u8,
}

impl Cell {
    const BLANK: Self = Self::byte(b' ');

    const fn byte(byte: u8) -> Self {
        Self { bytes: [byte, 0, 0, 0], length: 1 }
    }

    fn char(c: char) -> Self {
        let mut bytes = [0; 4];
        let length = c.encode_utf8(&mut bytes).len() as u8;
        Self { bytes, length }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.length)]
    }

    /// Adds a byte if this is a UTF-8 character that still lacks one.
    fn complete_with(&mut self, byte: u8) -> bool {
        let wanted = match self.bytes[0] {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 1,
        };
        let fits = self.length < wanted && (0x80..=0xBF).contains(&byte);
        if fits {
            self.bytes[usize::from(self.length)] = byte;
            self.length += 1;
        }
        fits
    }
}

/// Turns received bytes into the lines they left on the screen: escape sequences removed, text typed over or
/// erased resolved, and line endings as LF.
struct LogText {
    options: TextLogOptions,
    parser: EscapeParser,
    line: Vec<Cell>,
    cursor: usize,
    /// A CR came: the next character starts the line again.
    restart: bool,
    /// A CR ended the line, so a LF right after it belongs to it.
    skip_lf: bool,
    line_start: Option<SystemTime>,
    previous_line_start: Option<SystemTime>,
}

impl LogText {
    /// A line is broken here, to bound memory when no line ending ever comes.
    const MAX_LINE: usize = 16 << 10;
    /// A title or similar sequence that goes on past this was never one. It must not swallow the rest of the log.
    const MAX_STRING: usize = 1024;
    /// Programs move the cursor further than any screen is wide to find its right edge.
    const MAX_MOVE: usize = 256;

    fn new(options: TextLogOptions) -> Self {
        Self {
            options,
            parser: EscapeParser::default(),
            line: Vec::new(),
            cursor: 0,
            restart: false,
            skip_lf: false,
            line_start: None,
            previous_line_start: None,
        }
    }

    fn set_options(&mut self, options: TextLogOptions) {
        if options.timestamps.origin != self.options.timestamps.origin {
            self.previous_line_start = None;
        }
        self.options = options;
    }

    fn process(&mut self, input: &[u8], at: SystemTime, out: &mut Vec<u8>) {
        for &byte in input {
            let in_string = self.parser.string_length();
            match self.parser.feed(byte) {
                Step::Plain => self.plain(byte, at, out),
                Step::Csi(end) => self.edit(end),
                Step::Esc(_) => {}
                Step::Sequence => {
                    // Everything the device prints must end up in the log, so a string sequence also ends with
                    // its line.
                    if in_string.is_some() && byte == b'\n' {
                        self.parser.abandon();
                        self.plain(byte, at, out);
                    } else if self.parser.string_length() >= Some(Self::MAX_STRING) {
                        self.parser.abandon();
                    }
                }
            }
        }
    }

    fn plain(&mut self, byte: u8, at: SystemTime, out: &mut Vec<u8>) {
        let skip_lf = std::mem::take(&mut self.skip_lf);
        match byte {
            b'\n' if skip_lf => {}
            b'\n' => self.end_line(out),
            b'\r' if self.options.cr_as_crlf => {
                self.end_line(out);
                self.skip_lf = true;
            }
            b'\r' => self.restart = true,
            0x08 => {
                if std::mem::take(&mut self.restart) {
                    self.cursor = 0;
                }
                self.cursor = self.cursor.saturating_sub(1);
            }
            0x00..0x20 if byte != b'\t' => {}
            0x7F => {}
            _ => self.character(byte, at, out),
        }
    }

    fn character(&mut self, byte: u8, at: SystemTime, out: &mut Vec<u8>) {
        if std::mem::take(&mut self.restart) {
            self.line.clear();
            self.cursor = 0;
            self.line_start = None;
        }
        let cell = match self.options.encoding {
            _ if byte < 0x80 => Cell::byte(byte),
            TextEncoding::Latin1 => Cell::char(char::from(byte)),
            TextEncoding::Ascii => Cell::char('·'),
            TextEncoding::Utf8 => {
                let previous = self.cursor.checked_sub(1).and_then(|i| self.line.get_mut(i));
                if previous.is_some_and(|cell| cell.complete_with(byte)) {
                    return;
                }
                Cell::byte(byte)
            }
        };
        if self.cursor >= Self::MAX_LINE {
            self.end_line(out);
        }
        self.line_start.get_or_insert(at);
        if self.cursor >= self.line.len() {
            self.line.resize(self.cursor + 1, Cell::BLANK);
        }
        self.line[self.cursor] = cell;
        self.cursor += 1;
    }

    /// Follows the sequences that shells use to edit a command line.
    fn edit(&mut self, end: u8) {
        if !matches!(end, b'C' | b'D' | b'J' | b'K' | b'P' | b'@') || self.parser.standard_params().is_none() {
            return;
        }
        // The cursor is put somewhere in the line, so the line is being edited and not replaced. Erasing from the
        // start only makes way for a replacement; the old text goes when that comes.
        if self.restart && matches!(end, b'C' | b'P' | b'@') {
            self.restart = false;
            self.cursor = 0;
        }
        let count = self.parser.param(0, 1);
        match end {
            b'C' if count >= Self::MAX_MOVE => self.cursor = self.cursor.max(self.line.len()),
            b'C' => self.cursor += count,
            b'D' => self.cursor = self.cursor.saturating_sub(count),
            b'J' | b'K' if !self.restart => match self.parser.param(0, 0) {
                0 => self.line.truncate(self.cursor),
                1 if end == b'K' => {
                    let erased = self.line.len().min(self.cursor + 1);
                    self.line[..erased].fill(Cell::BLANK);
                }
                2 if end == b'K' => self.line.clear(),
                _ => {}
            },
            b'P' if self.cursor < self.line.len() => {
                let last = self.line.len().min(self.cursor.saturating_add(count));
                self.line.drain(self.cursor..last);
            }
            b'@' if self.cursor < self.line.len() && count < Self::MAX_MOVE => {
                self.line.splice(self.cursor..self.cursor, std::iter::repeat_n(Cell::BLANK, count));
                // As on a screen, what is pushed past the right edge is gone.
                self.line.truncate(Self::MAX_LINE);
            }
            _ => {}
        }
    }

    /// Writes the line, which may be empty.
    fn end_line(&mut self, out: &mut Vec<u8>) {
        // Backspace, space, backspace is how most devices rub out a character. The space is not part of the line.
        while self.line.len() > self.cursor && self.line.last().is_some_and(|c| c.as_bytes() == b" ") {
            self.line.pop();
        }
        if let Some(start) = self.line_start.take() {
            if let Some(time) = self.options.timestamps.format(start, self.previous_line_start) {
                out.extend(format!("[{time}] ").bytes());
            }
            self.previous_line_start = Some(start);
        }
        out.extend(self.line.iter().flat_map(Cell::as_bytes));
        out.push(b'\n');
        self.line.clear();
        self.cursor = 0;
        self.restart = false;
    }

    /// Writes a line that has not ended yet, if there is one. What comes next continues neither that line nor an
    /// escape sequence in it.
    fn finish_line(&mut self, out: &mut Vec<u8>) {
        if !self.line.is_empty() {
            self.end_line(out);
        }
        self.parser.abandon();
        self.cursor = 0;
        self.restart = false;
        self.skip_lf = false;
        self.line_start = None;
    }
}

// MARK: Names and times

/// Local date and time for notes in a log, for example "2026-11-07 22:10:08".
pub fn local_timestamp(at: SystemTime) -> String {
    local(at).strftime("%Y-%m-%d %H:%M:%S").to_string()
}

/// The name of a log file from a template in which `{date}`, `{time}` and `{device}` are filled in.
///
/// The result is one file name that macOS, Windows and Linux all accept: characters that any of them forbids become
/// dashes. It ends in `.log` unless the template ends in an extension of its own. A template that leaves nothing
/// usable is replaced by `DEFAULT_FILE_NAME`.
pub fn file_name(template: &str, device: &str, at: SystemTime) -> String {
    let template = if template.trim().is_empty() { DEFAULT_FILE_NAME } else { template.trim() };
    let name = fill_in(template, device, at);
    if name.is_empty() { fill_in(DEFAULT_FILE_NAME, device, at) } else { name }
}

/// As `file_name`, but empty when the template leaves nothing usable.
fn fill_in(template: &str, device: &str, at: SystemTime) -> String {
    // File systems allow 255 bytes or more. This leaves room for what a copy or an archive adds.
    const MAX_STEM: usize = 200;

    let (stem, extension) = split_extension(template);
    let now = local(at);
    let stem = stem
        .replace("{date}", &now.strftime("%Y-%m-%d").to_string())
        .replace("{time}", &now.strftime("%H-%M-%S").to_string())
        .replace("{device}", device);
    let mut stem: String = stem.chars().map(|c| if is_forbidden(c) { '-' } else { c }).collect();
    stem.truncate(stem.floor_char_boundary(MAX_STEM));
    // A leading dot would hide the file, and Windows drops dots and spaces at the end.
    let mut stem = stem.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_owned();
    if stem.is_empty() {
        return stem;
    }
    // Windows reads "COM3.log" and "COM3.old.log" as the port itself.
    let base = stem.find('.').unwrap_or(stem.len());
    if is_reserved(&stem[..base]) {
        stem.insert(base, '_');
    }
    format!("{stem}.{extension}")
}

/// Splits off the extension written in a template. One that comes out of a filled-in name, such as the end of
/// "cu.usbmodem1", does not count.
fn split_extension(template: &str) -> (&str, &str) {
    match template.rsplit_once('.') {
        Some((stem, extension))
            if (1..=10).contains(&extension.len()) && extension.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            (stem, extension)
        }
        _ => (template, "log"),
    }
}

fn is_forbidden(c: char) -> bool {
    c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
}

/// Names that mean a device to Windows, whatever their extension.
fn is_reserved(base: &str) -> bool {
    let base = base.trim_end().to_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let number = base.strip_prefix("COM").or_else(|| base.strip_prefix("LPT"));
    number.is_some_and(|n| {
        let mut chars = n.chars();
        matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::TimestampMode;
    use jiff::civil::date;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn options(mode: TimestampMode) -> TextLogOptions {
        TextLogOptions {
            timestamps: TimestampFormatter::new(mode, SystemTime::UNIX_EPOCH),
            cr_as_crlf: false,
            encoding: TextEncoding::Utf8,
        }
    }

    fn plain() -> TextLogOptions {
        options(TimestampMode::Off)
    }

    fn at(seconds: f64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs_f64(seconds)
    }

    fn text(log: &mut LogText, input: impl AsRef<[u8]>) -> String {
        let mut out = Vec::new();
        log.process(input.as_ref(), at(1.0), &mut out);
        String::from_utf8(out).unwrap()
    }

    /// The whole log of one input, closed at its end, given at once and then byte by byte.
    fn logged_with(options: TextLogOptions, input: impl AsRef<[u8]>) -> String {
        let input = input.as_ref();
        let run = |chunks: &mut dyn Iterator<Item = &[u8]>| {
            let mut log = LogText::new(options);
            let mut out = Vec::new();
            chunks.for_each(|chunk| log.process(chunk, at(1.0), &mut out));
            log.finish_line(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        };
        let whole = run(&mut std::iter::once(input));
        assert_eq!(run(&mut input.chunks(1)), whole, "split into single bytes");
        whole
    }

    fn logged(input: impl AsRef<[u8]>) -> String {
        logged_with(plain(), input)
    }

    // MARK: Text

    #[test]
    fn escape_sequences_are_removed() {
        assert_eq!(logged("\x1b[1;31mERR\x1b[0m boom\r\n\x1b]0;title\x07ok\r"), "ERR boom\nok\n");
        assert_eq!(logged("\x1b(Ba\x1bP1;2q#0\x1b\\b\x1b]0;t\x1b\\c\x07\0\n"), "abc\n");
    }

    #[test]
    fn a_sequence_that_never_ends_does_not_swallow_the_log() {
        assert_eq!(logged("a\x1b]0;never ends\r\nb\nc\n"), "a\nb\nc\n");
        assert_eq!(logged("\x1b]x\x18one \x1b]y\x1atwo\n"), "one two\n");
        assert_eq!(logged(format!("\x1b]{}kept\n", "x".repeat(1024))), "kept\n");
        assert_eq!(logged(format!("\x1bP{}kept\n", "x".repeat(1024))), "kept\n");
    }

    #[test]
    fn text_after_a_lone_cr_replaces_the_line() {
        assert_eq!(logged("uart:~$ \rlog line\r\n"), "log line\n");
        assert_eq!(logged("Loading... 10%\rLoading... 99%\rDone\r\n"), "Done\n");
        assert_eq!(logged("$ old\r\x1b[K$ new\r\n"), "$ new\n");
    }

    #[test]
    fn a_line_ended_with_cr_cr_lf_is_kept() {
        assert_eq!(logged("text\r\r\n"), "text\n");
        assert_eq!(logged("text\r\0\n"), "text\n");
        assert_eq!(logged("text\r\x1b[K\r\n"), "text\n");
    }

    #[test]
    fn a_lone_cr_ends_the_line_when_the_screen_shows_it_so() {
        let mut log = LogText::new(TextLogOptions { cr_as_crlf: true, ..plain() });
        assert_eq!(text(&mut log, "one\rtwo\r"), "one\ntwo\n");
        assert_eq!(text(&mut log, "a\r\nb\r") + &text(&mut log, "\nc\r\rd\n"), "a\nb\nc\n\nd\n");
        log.options.cr_as_crlf = false;
        assert_eq!(text(&mut log, "line one\rline two\r\n"), "line two\n");
    }

    #[test]
    fn rubbed_out_characters_are_gone() {
        assert_eq!(logged("$ hx\x08 \x08elp\r\n"), "$ help\n");
        assert_eq!(logged("$ help\x08 \x08\x08 \x08\r\n"), "$ he\n");
        assert_eq!(logged("$ help\x08\x1b[K\r\n"), "$ hel\n");
        assert_eq!(logged("é\x08 \x08e\r\n"), "e\n");
        assert_eq!(logged("\x08\x08a  \r\n"), "a  \n", "spaces the device printed stay");
    }

    #[test]
    fn a_command_edited_in_the_middle_reads_as_it_was_sent() {
        // Cursor left twice, then a character put in by rewriting the rest of the line.
        assert_eq!(logged("$ abc\x08\x08Xbc\x08\x08\r\n"), "$ aXbc\n");
        assert_eq!(logged("$ abc\x1b[2D\x1b[1@X\r\n"), "$ aXbc\n");
        assert_eq!(logged("$ abc\x1b[2D\x1b[P\r\n"), "$ ac\n");
        // The whole line redrawn and the cursor put back, as small shells do on every key.
        assert_eq!(logged("$ ab\r$ abc\x1b[0K\r\x1b[5Cd\r\n"), "$ abcd\n");
    }

    #[test]
    fn absurd_cursor_moves_are_harmless() {
        assert_eq!(logged("ab\x1b[999C\x1b[6nc\r\n"), "abc\n");
        assert_eq!(logged("ab\x1b[99999999999999999999D\x1b[18446744073709551615Pc\n"), "ac\n");
        let wide = logged("\x1b[255C".repeat(1000) + "x\n");
        assert!(wide.len() <= 255_001 + 1 && wide.ends_with("x\n"));
    }

    #[test]
    fn text_is_written_as_utf8() {
        let with = |encoding| TextLogOptions { encoding, ..plain() };
        assert_eq!(logged_with(with(TextEncoding::Latin1), b"caf\xe9\n"), "café\n");
        assert_eq!(logged_with(with(TextEncoding::Ascii), b"caf\xe9\n"), "caf·\n");
        assert_eq!(logged("日本\n"), "日本\n");
        let mut raw = Vec::new();
        LogText::new(plain()).process(b"a\xff\xe2\x82b\n", at(0.0), &mut raw);
        assert_eq!(raw, b"a\xff\xe2\x82b\n", "what is not UTF-8 is kept as it came");
    }

    #[test]
    fn lines_have_the_time_of_their_first_character() {
        let mut log = LogText::new(options(TimestampMode::Elapsed));
        let mut out = Vec::new();
        log.process(b"\x1b[0m", at(1.0), &mut out);
        log.process(b"one", at(2.0), &mut out);
        log.process(b" more\r\n\r\nold", at(3.0), &mut out);
        log.process(b"\rnew\n", at(4.0), &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "[    2.000] one more\n\n[    4.000] new\n");
    }

    #[test]
    fn an_endless_line_is_broken_up() {
        let out = logged("A".repeat(40_000));
        assert_eq!(out.lines().map(str::len).collect::<Vec<_>>(), [16_384, 16_384, 40_000 - 2 * 16_384]);
        assert_eq!(logged("A".repeat(16_384) + "\n").lines().count(), 1);
    }

    #[test]
    fn blanks_put_in_do_not_make_a_line_longer_than_the_limit() {
        let mut log = LogText::new(plain());
        let mut out = Vec::new();
        log.process(b"start\x1b[2D", at(1.0), &mut out);
        for _ in 0..200 {
            log.process(b"\x1b[255@", at(1.0), &mut out);
            assert!(log.line.len() <= LogText::MAX_LINE);
        }
        log.process(b"X\r\n", at(1.0), &mut out);
        assert_eq!(out, b"staX\n", "the end of the word was pushed off the edge");
    }

    #[test]
    fn another_origin_starts_delta_times_again() {
        let stamped = |origin| TextLogOptions {
            timestamps: TimestampFormatter::new(TimestampMode::Delta, at(origin)),
            ..plain()
        };
        let mut log = LogText::new(stamped(0.0));
        let mut out = Vec::new();
        log.process(b"a\n", at(1.0), &mut out);
        log.set_options(TextLogOptions { cr_as_crlf: true, ..stamped(0.0) });
        log.process(b"b\n", at(1.5), &mut out);
        log.set_options(stamped(600.0));
        log.process(b"c\n", at(600.5), &mut out);
        assert_eq!(String::from_utf8(out).unwrap(), "[+   0.000] a\n[+   0.500] b\n[+   0.000] c\n");
    }

    // MARK: Files

    struct Fixture {
        _folder: tempfile::TempDir,
        path: PathBuf,
    }

    fn fixture() -> Fixture {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("Baudfox Logs").join("session.log");
        Fixture { _folder: folder, path }
    }

    fn start(path: &Path, format: LogFormat) -> SessionLogger {
        SessionLogger::start(path, format, plain(), |error| panic!("{error}")).unwrap()
    }

    #[test]
    fn a_text_log_holds_notes_stamps_and_the_unfinished_last_line() {
        let f = fixture();
        std::fs::create_dir_all(f.path.parent().unwrap()).unwrap();
        std::fs::write(&f.path, "earlier\n").unwrap();
        let log = start(&f.path, LogFormat::Text);
        log.received(b"\x1b[32mboot\x1b[0m ok\r\npart".into(), at(0.0));
        log.note("connected");
        log.received(b"before".into(), at(0.0));
        log.set_paused(true);
        log.received(b"dropped\n".into(), at(0.0));
        log.note("dropped");
        log.set_paused(false);
        log.received(b"after\n".into(), at(0.0));
        log.set_options(options(TimestampMode::Elapsed));
        log.received(b"stamped\r\n".into(), at(1.5));
        log.received(b"tail".into(), at(2.0));
        log.close();
        assert_eq!(
            std::fs::read_to_string(&f.path).unwrap(),
            "earlier\nboot ok\npart\n--- connected ---\nbefore\nafter\n[    1.500] stamped\n[    2.000] tail\n"
        );
        assert!(log.failure().is_none());
    }

    #[test]
    fn a_note_cuts_off_an_unfinished_sequence() {
        let f = fixture();
        let log = start(&f.path, LogFormat::Text);
        for unfinished in ["two\x1b]0;ti", "one\x1b[3", "\x1b[5C\x1b(", "gone\x1b[2K"] {
            log.received(unfinished.into(), at(0.0));
            log.note("lost");
            log.received(b"Booting v1\r\n".into(), at(0.0));
        }
        log.close();
        assert_eq!(
            std::fs::read_to_string(&f.path).unwrap(),
            "two\n--- lost ---\nBooting v1\none\n--- lost ---\nBooting v1\n".to_owned()
                + &"--- lost ---\nBooting v1\n".repeat(2)
        );
    }

    #[test]
    fn pausing_ends_a_line_only_when_it_changes_something() {
        let f = fixture();
        let log = start(&f.path, LogFormat::Text);
        log.received(b"half\x1b[3".into(), at(0.0));
        log.set_paused(false);
        log.received(b"2m line\npart".into(), at(0.0));
        log.set_paused(true);
        log.set_paused(true);
        log.received(b"dropped".into(), at(0.0));
        log.set_paused(false);
        log.received(b"after\n".into(), at(0.0));
        log.close();
        assert_eq!(std::fs::read_to_string(&f.path).unwrap(), "half line\npart\nafter\n");
    }

    #[test]
    fn a_raw_log_is_exactly_what_was_received() {
        let f = fixture();
        let log = start(&f.path, LogFormat::Raw);
        log.received(vec![0x00, 0x1B, 0xFF], at(0.0));
        log.note("connected");
        log.received(b"\r\r\n".into(), at(0.0));
        log.close();
        assert_eq!(std::fs::read(&f.path).unwrap(), b"\x00\x1b\xff\r\r\n");
    }

    #[test]
    fn calls_after_close_do_nothing() {
        let f = fixture();
        let log = start(&f.path, LogFormat::Text);
        log.received(b"one\n".into(), at(0.0));
        log.close();
        log.received(b"two\n".into(), at(0.0));
        log.note("late");
        log.close();
        assert_eq!(std::fs::read_to_string(&f.path).unwrap(), "one\n");
    }

    #[test]
    fn lines_reach_the_file_while_the_log_is_open() {
        let f = fixture();
        let log = start(&f.path, LogFormat::Text);
        log.received(b"line\n".into(), at(0.0));
        let deadline = Instant::now() + Duration::from_secs(20);
        while std::fs::read(&f.path).unwrap().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(std::fs::read_to_string(&f.path).unwrap(), "line\n");
        log.close();
    }

    #[test]
    fn a_dropped_logger_still_finishes_its_file() {
        let f = fixture();
        let log = start(&f.path, LogFormat::Text);
        log.received(b"line\ntail".into(), at(0.0));
        let writer = log.writer.lock().unwrap().take().unwrap();
        drop(log);
        writer.join().unwrap();
        assert_eq!(std::fs::read_to_string(&f.path).unwrap(), "line\ntail\n");
    }

    #[test]
    fn a_log_that_cannot_be_opened_says_which() {
        let folder = tempfile::tempdir().unwrap();
        let result = SessionLogger::start(folder.path(), LogFormat::Text, plain(), |_| {});
        let message = result.err().unwrap().to_string();
        assert!(message.contains(&folder.path().display().to_string()), "{message}");
    }

    /// A raw log whose file cannot be written. A handle that is not open for writing fails the way a full disk does,
    /// on every platform.
    fn start_failing(f: &Fixture, on_error: impl FnOnce(LogError) + Send + 'static) -> SessionLogger {
        std::fs::create_dir_all(f.path.parent().unwrap()).unwrap();
        std::fs::write(&f.path, "").unwrap();
        let file = File::open(&f.path).unwrap();
        SessionLogger::with_file(f.path.clone(), file, LogFormat::Raw, plain(), on_error).unwrap()
    }

    #[test]
    fn a_write_error_is_reported_once_and_stops_the_log() {
        let f = fixture();
        let reports = Arc::new(AtomicUsize::new(0));
        let count = reports.clone();
        let log = start_failing(&f, move |_| {
            count.fetch_add(1, Ordering::SeqCst);
        });
        log.received(b"lost".into(), at(0.0));
        log.close();
        log.received(b"lost".into(), at(0.0));
        log.close();
        assert_eq!(reports.load(Ordering::SeqCst), 1);
        assert!(log.failure().unwrap().to_string().contains("session.log could not be written"));
    }

    #[test]
    fn the_error_handler_may_close_the_log_while_another_thread_does() {
        let f = fixture();
        let shared: Arc<OnceLock<SessionLogger>> = Arc::new(OnceLock::new());
        let in_handler = shared.clone();
        let log = start_failing(&f, move |_| {
            // The last write fails, so another thread is in `close` already or about to be.
            let log = in_handler.wait();
            let deadline = Instant::now() + Duration::from_secs(10);
            while log.writer.try_lock().is_ok() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(5));
            }
            log.close();
        });
        log.received(b"lost".into(), at(0.0));
        assert!(shared.set(log).is_ok());
        let (done, closed) = mpsc::channel();
        std::thread::spawn(move || {
            shared.wait().close();
            let _ = done.send(());
        });
        assert_eq!(closed.recv_timeout(Duration::from_secs(30)), Ok(()), "close never returned");
    }

    #[test]
    fn only_errors_that_say_nothing_about_the_data_are_passed_over_when_syncing() {
        let means_no_sync = |code| means_no_sync(&io::Error::from_raw_os_error(code));
        // EINVAL, ENOTTY, ENOTSUP; then EIO, ENXIO, EACCES, ENOSPC.
        #[cfg(target_os = "macos")]
        let (harmless, serious) = ([22, 25, 45], [5, 6, 13, 28]);
        #[cfg(target_os = "linux")]
        let (harmless, serious) = ([22, 25, 95], [5, 6, 13, 28]);
        // ERROR_INVALID_FUNCTION, _NOT_SUPPORTED, _INVALID_PARAMETER; then _ACCESS_DENIED, _NOT_READY, _DISK_FULL,
        // _IO_DEVICE.
        #[cfg(windows)]
        let (harmless, serious) = ([1, 50, 87], [5, 21, 112, 1117]);
        assert_eq!(harmless.map(means_no_sync), [true; 3]);
        assert_eq!(serious.map(means_no_sync), [false; 4]);
    }

    // MARK: Names

    fn name(template: &str, device: &str) -> String {
        let time = date(2026, 11, 7).at(22, 10, 8, 0).to_zoned(jiff::tz::TimeZone::system()).unwrap();
        file_name(template, device, time.into())
    }

    #[test]
    fn a_template_is_filled_in() {
        assert_eq!(name(DEFAULT_FILE_NAME, "nRF52"), "2026-11-07 22-10-08 nRF52.log");
        assert_eq!(name("{device}-{date}", "J-Link"), "J-Link-2026-11-07.log");
        assert_eq!(name("{device}", "{time}"), "{time}.log", "a device's name is not a template");
    }

    #[test]
    fn characters_any_platform_forbids_are_replaced() {
        assert_eq!(name("{device}.txt", "cu.usb/modem:1"), "cu.usb-modem-1.txt");
        assert_eq!(name("a/b\\{device}", "<>:\"|?*\n"), "a-b---------.log");
        assert_eq!(name("{device}", r"..\..\secret"), "-..-secret.log");
    }

    #[test]
    fn only_the_template_decides_the_extension() {
        assert_eq!(name("{device}", "cu.usbmodem1"), "cu.usbmodem1.log");
        assert_eq!(name("{date}.{device}", "x.y"), "2026-11-07.x.y.log");
        assert_eq!(name("capture.bin", ""), "capture.bin");
        assert_eq!(name("trailing. ", ""), "trailing.log");
    }

    #[test]
    fn a_template_that_leaves_nothing_falls_back() {
        for template in ["", "  ", "...", "{device}", ".log"] {
            assert_eq!(name(template, " "), "2026-11-07 22-10-08.log", "{template:?}");
        }
    }

    #[test]
    fn names_windows_reserves_are_changed() {
        assert_eq!(name("{device}", "COM3"), "COM3_.log");
        assert_eq!(name("{device}.old.txt", "nul"), "nul_.old.txt");
        assert_eq!(name("{device}", "com¹"), "com¹_.log");
        assert_eq!(name("{device}", "COM10"), "COM10.log");
        assert_eq!(name("{device} {date}", "COM3"), "COM3 2026-11-07.log");
    }

    #[test]
    fn a_long_name_is_cut_between_characters() {
        let name = name("{device}.txt", &"é".repeat(400));
        assert_eq!(name, "é".repeat(100) + ".txt");
    }
}
