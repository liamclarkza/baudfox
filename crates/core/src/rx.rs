//! Received bytes on their way to the terminal emulator: line endings, timestamps, character sets,
//! and control characters made visible.

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use jiff::{Timestamp, Zoned, tz::TimeZone};

use crate::settings::{Emulation, TerminalSettings, TextEncoding, TimestampMode};

const BEL: u8 = 0x07;
const BS: u8 = 0x08;
const TAB: u8 = 0x09;
const LF: u8 = 0x0A;
const CR: u8 = 0x0D;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1A;
const ESC: u8 = 0x1B;
const DEL: u8 = 0x7F;

// MARK: Time

/// A moment in the computer's time zone.
pub(crate) fn local(at: SystemTime) -> Zoned {
    Timestamp::try_from(at).unwrap_or(Timestamp::UNIX_EPOCH).to_zoned(TimeZone::system())
}

/// Local time of day with milliseconds, for example "17:56:41.615".
pub fn time_of_day(at: SystemTime) -> String {
    local(at).strftime("%H:%M:%S%.3f").to_string()
}

/// Formats the time a line started, in the mode the session shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimestampFormatter {
    pub mode: TimestampMode,
    /// What elapsed time counts from.
    pub origin: SystemTime,
}

impl TimestampFormatter {
    pub fn new(mode: TimestampMode, origin: SystemTime) -> Self {
        Self { mode, origin }
    }

    /// The time without its brackets: "17:56:41.615", "   12.345" or "+   0.012"; `None` when timestamps are off.
    /// `previous` is when the previous line started. A clock that was set back counts as no time passed.
    pub fn format(&self, at: SystemTime, previous: Option<SystemTime>) -> Option<String> {
        let since = |start: SystemTime| at.duration_since(start).unwrap_or(Duration::ZERO).as_secs_f64();
        match self.mode {
            TimestampMode::Off => None,
            TimestampMode::Absolute => Some(time_of_day(at)),
            TimestampMode::Elapsed => Some(format!("{:9.3}", since(self.origin))),
            TimestampMode::Delta => Some(format!("+{:8.3}", previous.map_or(0.0, since))),
        }
    }
}

// MARK: Escape sequences

/// What a byte is to a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    /// Text, or a control character. Control characters act even in the middle of an escape sequence.
    Plain,
    /// Part of an escape sequence, or the end of one that has no variant of its own.
    Sequence,
    /// The end of `ESC x`.
    Esc(u8),
    /// The end of `ESC [ … x`. The parameters are in `EscapeParser::params`.
    Csi(u8),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum State {
    #[default]
    Ground,
    Escape,
    /// `ESC` and an intermediate byte, as in `ESC ( B`.
    Intermediate,
    Csi,
    Osc,
    /// DCS, SOS, PM and APC strings, which only ST ends.
    Text,
}

/// Finds escape sequences in a stream, by the same rules as the terminal emulator.
#[derive(Clone, Debug, Default)]
pub(crate) struct EscapeParser {
    state: State,
    params: Vec<u8>,
    string_length: usize,
}

impl EscapeParser {
    /// Longer parameter lists are cut off. Nothing sensible comes near this.
    const MAX_PARAMS: usize = 256;

    pub fn feed(&mut self, byte: u8) -> Step {
        match byte {
            ESC => {
                self.state = State::Escape;
                return Step::Sequence;
            }
            CAN | SUB => {
                self.state = State::Ground;
                return Step::Plain;
            }
            _ => {}
        }
        match self.state {
            State::Ground => Step::Plain,
            State::Osc | State::Text => {
                self.string_length += 1;
                if byte == BEL && self.state == State::Osc {
                    self.state = State::Ground;
                }
                Step::Sequence
            }
            State::Escape | State::Intermediate | State::Csi if byte < 0x20 => Step::Plain,
            State::Escape => self.after_escape(byte),
            State::Intermediate => {
                if (0x30..=0x7E).contains(&byte) {
                    self.state = State::Ground;
                }
                Step::Sequence
            }
            State::Csi => match byte {
                0x40..=0x7E => {
                    self.state = State::Ground;
                    Step::Csi(byte)
                }
                _ => {
                    if self.params.len() < Self::MAX_PARAMS {
                        self.params.push(byte);
                    }
                    Step::Sequence
                }
            },
        }
    }

    fn after_escape(&mut self, byte: u8) -> Step {
        self.state = match byte {
            b'[' => {
                self.params.clear();
                State::Csi
            }
            b']' => State::Osc,
            b'P' | b'X' | b'^' | b'_' => State::Text,
            0x20..=0x2F => State::Intermediate,
            0x30..=0x7E => {
                self.state = State::Ground;
                return Step::Esc(byte);
            }
            _ => State::Escape,
        };
        self.string_length = 0;
        Step::Sequence
    }

    /// Whether a sequence is unfinished.
    pub fn is_inside(&self) -> bool {
        self.state != State::Ground
    }

    /// Bytes so far of the string sequence being received; `None` outside one.
    pub fn string_length(&self) -> Option<usize> {
        matches!(self.state, State::Osc | State::Text).then_some(self.string_length)
    }

    /// Forgets an unfinished sequence.
    pub fn abandon(&mut self) {
        self.state = State::Ground;
    }

    /// The numeric parameter at `index`, or `default` when it is missing, zero or unreadable.
    pub fn param(&self, index: usize, default: usize) -> usize {
        let part = self.params.split(|&b| b == b';').nth(index);
        part.and_then(|p| std::str::from_utf8(p).ok()?.parse().ok()).filter(|&n| n > 0).unwrap_or(default)
    }

    /// The parameters when they are only numbers, as in standard sequences; `None` for private ones such as `?25`.
    pub fn standard_params(&self) -> Option<&str> {
        let standard = self.params.iter().all(|b| b.is_ascii_digit() || matches!(b, b';' | b':'));
        standard.then(|| std::str::from_utf8(&self.params).ok()).flatten()
    }
}

/// The colours and attributes the device has set, to put back after a timestamp.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Style {
    /// What each kind of attribute was last set with. Attributes are keyed by the code that sets them,
    /// colours by `FOREGROUND`, `BACKGROUND` and `UNDERLINE_COLOUR`.
    set: BTreeMap<u16, String>,
}

impl Style {
    const FOREGROUND: u16 = 38;
    const BACKGROUND: u16 = 48;
    const UNDERLINE_COLOUR: u16 = 58;

    /// Applies the parameters of an SGR sequence (`ESC [ … m`).
    fn apply(&mut self, params: &str) {
        let mut parts = params.split(';');
        while let Some(part) = parts.next() {
            let code: u16 = part.split(':').next().unwrap_or_default().parse().unwrap_or(0);
            let slot = match code {
                0 => {
                    self.set.clear();
                    continue;
                }
                1..=9 => code,
                21 => 4,
                22..=29 | 39 | 49 | 59 => {
                    let cleared: &[u16] = match code {
                        22 => &[1, 2],
                        25 => &[5, 6],
                        39 => &[Self::FOREGROUND],
                        49 => &[Self::BACKGROUND],
                        59 => &[Self::UNDERLINE_COLOUR],
                        _ => &[code - 20],
                    };
                    self.set.retain(|slot, _| !cleared.contains(slot));
                    continue;
                }
                30..=38 | 90..=97 => Self::FOREGROUND,
                40..=48 | 100..=107 => Self::BACKGROUND,
                58 => Self::UNDERLINE_COLOUR,
                _ => continue,
            };
            let mut value = part.to_owned();
            // "38;5;n" and "38;2;r;g;b" spread one colour over several parameters.
            if matches!(code, 38 | 48 | 58) && !part.contains(':') {
                let kind = parts.next().unwrap_or_default();
                let more = if kind == "2" { 3 } else { 1 };
                for item in std::iter::once(kind).chain(parts.by_ref().take(more)) {
                    value.push(';');
                    value.push_str(item);
                }
            }
            self.set.insert(slot, value);
        }
    }

    fn is_plain(&self) -> bool {
        self.set.is_empty()
    }

    /// The sequence that sets this style, starting from none.
    fn sequence(&self) -> String {
        let values: Vec<_> = self.set.values().map(String::as_str).collect();
        format!("\x1b[{}m", values.join(";"))
    }
}

// MARK: Processor

/// Turns what the device sends into what the terminal emulator is given.
///
/// The output depends only on the bytes and when they arrived, not on how they were split into reads.
pub struct RxProcessor {
    settings: TerminalSettings,
    origin: SystemTime,
    parser: EscapeParser,
    style: Style,
    saved_style: Style,
    /// Bytes of an unfinished UTF-8 character, held back when control characters are being shown.
    partial: Vec<u8>,
    /// The last byte was a CR, and what it means depends on the next one.
    after_cr: bool,
    /// The next visible character starts a line, or starts to overwrite one.
    at_line_start: bool,
    line_has_text: bool,
    /// Columns the timestamp takes up on the current line; 0 without one.
    stamp_width: usize,
    previous_line_start: Option<SystemTime>,
}

impl RxProcessor {
    /// `origin` is what elapsed timestamps count from: the moment the session connected.
    pub fn new(settings: TerminalSettings, origin: SystemTime) -> Self {
        Self {
            settings,
            origin,
            parser: EscapeParser::default(),
            style: Style::default(),
            saved_style: Style::default(),
            partial: Vec::new(),
            after_cr: false,
            at_line_start: true,
            line_has_text: false,
            stamp_width: 0,
            previous_line_start: None,
        }
    }

    pub fn settings(&self) -> &TerminalSettings {
        &self.settings
    }

    /// Uses other settings from the next byte on. What is already on screen does not change; to change that, reset
    /// the emulator and process the received bytes again with a new processor.
    ///
    /// Feed the result to the emulator before anything else. Another emulation or encoding cuts off an unfinished
    /// escape sequence or character, and the emulator has to leave it too. Otherwise the result is empty.
    #[must_use = "the emulator must be given these bytes"]
    pub fn set_settings(&mut self, settings: TerminalSettings) -> Vec<u8> {
        let mut out = Vec::new();
        if settings.emulation != self.settings.emulation || settings.encoding != self.settings.encoding {
            self.cut_off(&mut out);
        }
        self.settings = settings;
        out
    }

    /// What elapsed timestamps count from.
    pub fn origin(&self) -> SystemTime {
        self.origin
    }

    /// Starts elapsed and delta timestamps again from `origin`.
    pub fn reset_timestamps(&mut self, origin: SystemTime) {
        self.origin = origin;
        self.previous_line_start = None;
    }

    /// Ends the current line if there is anything on it, so that what comes next starts on a line of its own.
    /// Feed the result to the emulator before any text that is not from the device.
    pub fn force_line_break(&mut self) -> Vec<u8> {
        let mut out = Vec::new();
        self.cut_off(&mut out);
        if self.line_has_text || !self.at_line_start {
            out.extend([CR, LF]);
        }
        self.after_cr = false;
        self.start_line();
        out
    }

    /// Gives up an unfinished character or escape sequence, here and in the emulator.
    fn cut_off(&mut self, out: &mut Vec<u8>) {
        self.give_up_partial(out);
        if self.parser.is_inside() {
            self.parser.abandon();
            out.push(CAN);
        }
    }

    /// Processes one read, which arrived at `at`.
    pub fn process(&mut self, input: &[u8], at: SystemTime) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len() + 32);
        for &byte in input {
            self.process_byte(byte, at, &mut out);
        }
        out
    }

    fn process_byte(&mut self, byte: u8, at: SystemTime, out: &mut Vec<u8>) {
        let shows_controls = self.settings.emulation == Emulation::None;
        let step = if shows_controls { Step::Plain } else { self.parser.feed(byte) };
        if byte < 0x80 {
            self.give_up_partial(out);
        }

        if self.after_cr {
            self.after_cr = false;
            if byte == LF {
                out.push(LF);
                self.start_line();
                return;
            }
            if self.settings.cr_as_crlf {
                out.push(LF);
                self.start_line();
            }
            self.at_line_start = true;
        }

        if step != Step::Plain {
            self.push_encoded(byte, out);
            self.after_sequence(step, out);
            return;
        }
        match byte {
            CR => {
                out.push(CR);
                self.after_cr = true;
            }
            LF => {
                if self.settings.lf_as_crlf {
                    out.push(CR);
                }
                out.push(LF);
                self.start_line();
            }
            _ => {
                if self.is_visible(byte) {
                    self.start_text(at, out);
                }
                if shows_controls { self.push_shown(byte, out) } else { self.push_encoded(byte, out) }
            }
        }
    }

    /// The cursor is on a new, empty line.
    fn start_line(&mut self) {
        self.at_line_start = true;
        self.line_has_text = false;
        self.stamp_width = 0;
    }

    /// Whether a byte outside escape sequences puts something on the screen. Devices send nulls and other
    /// silent bytes between lines, and those must not start one.
    fn is_visible(&self, byte: u8) -> bool {
        match byte {
            TAB => true,
            BS => false,
            0x20..=0x7E | 0xA0..=0xFF => true,
            0x80..=0x9F if self.settings.encoding == TextEncoding::Ascii => true,
            _ => self.settings.emulation == Emulation::None,
        }
    }

    /// Called before each visible character. Writes the timestamp when it is the first of its line.
    fn start_text(&mut self, at: SystemTime, out: &mut Vec<u8>) {
        if !self.at_line_start {
            return;
        }
        self.at_line_start = false;
        self.line_has_text = true;
        let formatter = TimestampFormatter::new(self.settings.timestamps, self.origin);
        if let Some(time) = formatter.format(at, self.previous_line_start) {
            self.stamp_width = time.len() + 3;
            // The device's own colours must neither tint the timestamp nor be lost to it.
            let stamp = if self.style.is_plain() {
                format!("\x1b[2m[{time}]\x1b[22m ")
            } else {
                format!("\x1b[0;2m[{time}]\x1b[0m {}", self.style.sequence())
            };
            out.extend(stamp.bytes());
        }
        self.previous_line_start = Some(at);
    }

    /// Keeps track of what a finished escape sequence did to the line and to the text style.
    fn after_sequence(&mut self, step: Step, out: &mut Vec<u8>) {
        match step {
            Step::Esc(b'7') => self.saved_style = self.style.clone(),
            Step::Esc(b'8') => self.style = self.saved_style.clone(),
            Step::Esc(b'c') => {
                self.style = Style::default();
                self.saved_style = Style::default();
                self.start_line();
            }
            Step::Csi(end) => {
                let Some(params) = self.parser.standard_params() else { return };
                match end {
                    b'm' => self.style.apply(params),
                    b's' => self.saved_style = self.style.clone(),
                    b'u' => self.style = self.saved_style.clone(),
                    // Erasing the line from its start takes the old timestamp with it.
                    b'K' | b'J' if self.at_line_start && self.parser.param(0, 0) != 1 => {
                        self.line_has_text = false;
                        self.stamp_width = 0;
                    }
                    b'C' if self.at_line_start => self.skip_stamp(out),
                    b'G' | b'`' => match self.parser.param(0, 1) {
                        1 => self.at_line_start = true,
                        _ => self.skip_stamp(out),
                    },
                    b'H' | b'f' => {
                        // On some other line, which may or may not have a timestamp.
                        self.at_line_start = self.at_line_start && self.parser.param(1, 1) == 1;
                        self.stamp_width = 0;
                    }
                    b'A' | b'B' | b'E' | b'F' | b'd' => self.stamp_width = 0,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// The device counted columns from the start of its text, which is where the timestamp ends.
    fn skip_stamp(&mut self, out: &mut Vec<u8>) {
        if self.stamp_width > 0 {
            out.extend(format!("\x1b[{}C", self.stamp_width).bytes());
            self.at_line_start = false;
        }
    }

    // MARK: Characters

    /// One byte for the emulator, as UTF-8.
    fn push_encoded(&self, byte: u8, out: &mut Vec<u8>) {
        match self.settings.encoding {
            _ if byte < 0x80 => out.push(byte),
            TextEncoding::Utf8 => out.push(byte),
            TextEncoding::Latin1 => push_char(char::from(byte), out),
            TextEncoding::Ascii => push_char('·', out),
        }
    }

    /// One byte with nothing hidden: control characters as symbols, and bytes that are no character in the
    /// session's encoding the way they are typed in the send bar, as `\x9B`.
    fn push_shown(&mut self, byte: u8, out: &mut Vec<u8>) {
        match byte {
            TAB | BS => out.push(byte),
            0..0x20 => push_char(char::from_u32(0x2400 + u32::from(byte)).unwrap_or('·'), out),
            DEL => push_char('\u{2421}', out),
            0x20..0x7F => out.push(byte),
            0xA0.. if self.settings.encoding == TextEncoding::Latin1 => push_char(char::from(byte), out),
            _ if self.settings.encoding == TextEncoding::Utf8 => {
                self.partial.push(byte);
                self.push_complete(out);
            }
            _ => push_hex(&[byte], out),
        }
    }

    /// Moves what is certain out of `partial`: a finished character, or bytes that cannot be part of one.
    fn push_complete(&mut self, out: &mut Vec<u8>) {
        while !self.partial.is_empty() {
            match std::str::from_utf8(&self.partial) {
                // U+0080 to U+009F are control characters to the emulator.
                Ok(text) if text.chars().any(char::is_control) => push_hex(&self.partial, out),
                Ok(text) => out.extend(text.bytes()),
                Err(error) => {
                    let Some(length) = error.error_len() else { return };
                    push_hex(&self.partial[..length], out);
                    self.partial.drain(..length);
                    continue;
                }
            }
            self.partial.clear();
        }
    }

    /// Shows the bytes of a character that will not be finished.
    fn give_up_partial(&mut self, out: &mut Vec<u8>) {
        push_hex(&self.partial, out);
        self.partial.clear();
    }
}

fn push_char(c: char, out: &mut Vec<u8>) {
    out.extend(c.encode_utf8(&mut [0; 4]).bytes());
}

fn push_hex(bytes: &[u8], out: &mut Vec<u8>) {
    for byte in bytes {
        out.extend(format!("\\x{byte:02X}").bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: SystemTime = SystemTime::UNIX_EPOCH;

    fn at(seconds: f64) -> SystemTime {
        START + Duration::from_secs_f64(seconds)
    }

    fn rx(change: impl FnOnce(&mut TerminalSettings)) -> RxProcessor {
        let mut settings = TerminalSettings::default();
        change(&mut settings);
        RxProcessor::new(settings, START)
    }

    fn elapsed() -> RxProcessor {
        rx(|s| s.timestamps = TimestampMode::Elapsed)
    }

    fn feed(p: &mut RxProcessor, input: impl AsRef<[u8]>, seconds: f64) -> String {
        String::from_utf8_lossy(&p.process(input.as_ref(), at(seconds))).into_owned()
    }

    /// Escape sequences shortened to `<…>`, so that expectations can be read.
    fn readable(text: &str) -> String {
        text.replace("\x1b[2m", "<").replace("\x1b[22m", ">").replace('\x1b', "ESC")
    }

    #[test]
    fn a_lone_lf_returns_to_the_start_of_the_line_when_asked() {
        assert_eq!(feed(&mut rx(|_| ()), "a\nb", 0.0), "a\r\nb");
        assert_eq!(feed(&mut rx(|s| s.lf_as_crlf = false), "a\nb", 0.0), "a\nb");
    }

    #[test]
    fn a_crlf_stays_one_line_ending() {
        let mut p = rx(|s| s.cr_as_crlf = true);
        assert_eq!(feed(&mut p, "a\r\nb\r", 0.0) + &feed(&mut p, "\nc", 0.0), "a\r\nb\r\nc");
    }

    #[test]
    fn a_lone_cr_moves_to_the_next_line_when_asked() {
        let mut p = rx(|s| s.cr_as_crlf = true);
        assert_eq!(feed(&mut p, "a\r", 0.0) + &feed(&mut p, "b", 0.0), "a\r\nb");
        assert_eq!(feed(&mut rx(|_| ()), "a\rb", 0.0), "a\rb");
    }

    #[test]
    fn each_line_gets_the_time_it_started() {
        let mut p = elapsed();
        assert_eq!(readable(&feed(&mut p, "hi\r\nyo", 1.5)), "<[    1.500]> hi\r\n<[    1.500]> yo");
        assert_eq!(feed(&mut p, " there\n", 2.0), " there\r\n");
        assert_eq!(readable(&feed(&mut p, "x", 3.25)), "<[    3.250]> x");
    }

    #[test]
    fn delta_counts_from_the_previous_line() {
        let mut p = rx(|s| s.timestamps = TimestampMode::Delta);
        assert_eq!(readable(&feed(&mut p, "ab", 5.0)), "<[+   0.000]> ab");
        assert_eq!(feed(&mut p, "cd\n", 5.2), "cd\r\n");
        assert_eq!(readable(&feed(&mut p, "e", 5.5)), "<[+   0.500]> e");
        p.reset_timestamps(at(6.0));
        assert_eq!(readable(&feed(&mut p, "\nf", 6.5)), "\r\n<[+   0.000]> f");
    }

    #[test]
    fn time_of_day_is_local_with_milliseconds() {
        let noon = jiff::civil::date(2026, 11, 7).at(12, 1, 2, 345_000_000).to_zoned(TimeZone::system()).unwrap();
        let formatter = TimestampFormatter::new(TimestampMode::Absolute, START);
        assert_eq!(formatter.format(noon.into(), None).unwrap(), "12:01:02.345");
    }

    #[test]
    fn a_clock_set_back_shows_no_time_passed() {
        let elapsed = TimestampFormatter::new(TimestampMode::Elapsed, at(10.0));
        assert_eq!(elapsed.format(at(3.0), None).unwrap(), "    0.000");
        let delta = TimestampFormatter::new(TimestampMode::Delta, START);
        assert_eq!(delta.format(at(3.0), Some(at(4.0))).unwrap(), "+   0.000");
    }

    #[test]
    fn text_written_over_a_line_gets_a_new_time() {
        let mut p = elapsed();
        assert_eq!(readable(&feed(&mut p, "uart:~$ ", 1.0)), "<[    1.000]> uart:~$ ");
        assert_eq!(readable(&feed(&mut p, "\rlog line\r\n", 2.0)), "\r<[    2.000]> log line\r\n");
    }

    #[test]
    fn escape_sequences_and_silent_bytes_do_not_start_a_line() {
        for silent in
            ["\x1b[0m", "\x1b[2J\x1b[H", "\x1b[6n", "\x1b]0;title\x07", "\x1b(B", "\x1bP1;2q#0\x1b\\", "\0\x07"]
        {
            let mut p = elapsed();
            assert_eq!(feed(&mut p, silent, 1.0), silent, "passed on at once");
            assert_eq!(readable(&feed(&mut p, "text", 2.0)), "<[    2.000]> text", "{silent:?}");
        }
    }

    #[test]
    fn a_timestamp_keeps_clear_of_the_colours_around_it() {
        let mut p = elapsed();
        assert_eq!(feed(&mut p, "\x1b[01;31mred\n", 1.0), "\x1b[01;31m\x1b[0;2m[    1.000]\x1b[0m \x1b[01;31mred\r\n");
        // Still red on the next line, until it is turned off.
        assert_eq!(feed(&mut p, "x\n", 1.0), "\x1b[0;2m[    1.000]\x1b[0m \x1b[01;31mx\r\n");
        assert_eq!(readable(&feed(&mut p, "\x1b[mx", 1.0)), "ESC[m<[    1.000]> x");
    }

    #[test]
    fn style_follows_the_sequences_that_set_it() {
        let style = |sequences: &[&str]| {
            let mut style = Style::default();
            sequences.iter().for_each(|s| style.apply(s));
            if style.is_plain() { String::new() } else { style.sequence().replace('\x1b', "") }
        };
        assert_eq!(style(&["1;38;5;0;4", "22"]), "[4;38;5;0m");
        assert_eq!(style(&["48;2;1;2;3;7", "27"]), "[48;2;1;2;3m");
        assert_eq!(style(&["38:2::1:2:3;4:3"]), "[4:3;38:2::1:2:3m");
        assert_eq!(style(&["31;42;1", "39", "49", "22"]), "");
        assert_eq!(style(&["31", "0;32"]), "[32m");
        assert_eq!(style(&["31", "38;5", "38", ""]), "");
    }

    #[test]
    fn moving_along_a_stamped_line_allows_for_the_timestamp() {
        let mut p = elapsed();
        feed(&mut p, "$ abc", 1.0);
        // A shell putting its cursor back into the command being edited.
        assert_eq!(feed(&mut p, "\r\x1b[3C", 2.0), "\r\x1b[3C\x1b[12C");
        assert_eq!(feed(&mut p, "x", 2.0), "x");
        assert_eq!(feed(&mut p, "\x1b[4G", 2.0), "\x1b[4G\x1b[12C");
        // With the line erased there is no timestamp to allow for.
        assert_eq!(feed(&mut p, "\r\x1b[K\x1b[3C", 3.0), "\r\x1b[K\x1b[3C");
        assert_eq!(readable(&feed(&mut p, "y", 3.0)), "<[    3.000]> y");
    }

    #[test]
    fn text_placed_away_from_the_line_start_gets_no_timestamp() {
        let mut p = elapsed();
        assert_eq!(feed(&mut p, "\n\x1b[5;10Hmenu", 1.0), "\r\n\x1b[5;10Hmenu");
    }

    #[test]
    fn a_forced_break_only_ends_a_line_that_has_something_on_it() {
        let mut p = rx(|_| ());
        assert_eq!(p.force_line_break(), b"");
        feed(&mut p, "text", 0.0);
        assert_eq!(p.force_line_break(), b"\r\n");
        assert_eq!(p.force_line_break(), b"");
        feed(&mut p, "text\r\n", 0.0);
        assert_eq!(p.force_line_break(), b"");
        // After a lone CR the cursor is back at the start, but the text is still there.
        feed(&mut p, "text\r", 0.0);
        assert_eq!(p.force_line_break(), b"\r\n");
        assert_eq!(feed(&mut p, "\n", 0.0), "\r\n", "the break used up the CR");
    }

    #[test]
    fn a_forced_break_cancels_an_unfinished_sequence() {
        let mut p = rx(|_| ());
        feed(&mut p, "text\x1b]0;tit", 0.0);
        assert_eq!(p.force_line_break(), b"\x18\r\n");
    }

    #[test]
    fn changing_how_bytes_are_read_cuts_off_what_is_unfinished() {
        let mut p = rx(|_| ());
        let with = |change: fn(&mut TerminalSettings)| {
            let mut settings = TerminalSettings::default();
            change(&mut settings);
            settings
        };
        feed(&mut p, "\x1b]0;tit", 0.0);
        assert_eq!(p.set_settings(with(|s| s.timestamps = TimestampMode::Elapsed)), b"", "the title goes on");
        assert_eq!(feed(&mut p, "le\x07\x1b[3", 0.0), "le\x07\x1b[3");
        assert_eq!(p.set_settings(with(|s| s.emulation = Emulation::None)), b"\x18");
        assert_eq!(feed(&mut p, b"1mhello\xe2\x82", 0.0), "1mhello");
        assert_eq!(p.set_settings(with(|s| s.encoding = TextEncoding::Latin1)), br"\xE2\x82");
        assert_eq!(feed(&mut p, b"\xac\n", 0.0), "\u{AC}\r\n");
    }

    #[test]
    fn without_emulation_control_characters_are_symbols() {
        let mut p = rx(|s| s.emulation = Emulation::None);
        assert_eq!(feed(&mut p, b"\x1bA\x00\x7f\x0c\tz\r\n", 0.0), "␛A␀␡␌\tz\r\n");
    }

    #[test]
    fn without_emulation_every_8_bit_byte_shows() {
        let shown = |encoding, bytes: &[u8]| {
            let mut p = rx(|s| (s.emulation, s.encoding) = (Emulation::None, encoding));
            feed(&mut p, bytes, 0.0) + &String::from_utf8_lossy(&p.force_line_break())
        };
        assert_eq!(shown(TextEncoding::Latin1, b"\x9b\xe9"), "\\x9Bé\r\n");
        assert_eq!(shown(TextEncoding::Ascii, b"\x9b\xe9"), "\\x9B\\xE9\r\n");
        assert_eq!(shown(TextEncoding::Utf8, b"\xc3\xa9\xe2\xff\x80A\xe2\x82"), "é\\xE2\\xFF\\x80A\\xE2\\x82\r\n");
        assert_eq!(shown(TextEncoding::Utf8, b"\xc2\x9b\xe2\x82\n"), "\\xC2\\x9B\\xE2\\x82\r\n");
    }

    #[test]
    fn single_byte_encodings_become_utf8() {
        assert_eq!(feed(&mut rx(|s| s.encoding = TextEncoding::Latin1), b"caf\xe9", 0.0), "café");
        assert_eq!(feed(&mut rx(|s| s.encoding = TextEncoding::Ascii), b"caf\xe9", 0.0), "caf·");
    }

    #[test]
    fn the_output_does_not_depend_on_how_the_input_was_split() {
        let input: &[u8] = b"\x1b[1;31mE\x1b[0m r\xc3\xa9sum\xe2\x82\xac\r\n\n\r\rx\r\x1b[4Cy\x1b]0;a\r\nb\x07\xff\xc3\n\x1b[38;5;9m\0z\r\
            \x1b[Kq\x1b[\n1mw\xe2\x82\r\n\x1b7\x1b[4mu\n\x1b8v\x1b[5Gw\x1bP\nq\x1b\\end\r";
        for emulation in [Emulation::Xterm, Emulation::None] {
            for encoding in [TextEncoding::Utf8, TextEncoding::Latin1, TextEncoding::Ascii] {
                for cr_as_crlf in [false, true] {
                    let fresh = || {
                        rx(|s| {
                            s.timestamps = TimestampMode::Elapsed;
                            (s.emulation, s.encoding, s.cr_as_crlf) = (emulation, encoding, cr_as_crlf);
                        })
                    };
                    let whole = fresh().process(input, at(1.0));
                    for split in 1..input.len() {
                        let mut p = fresh();
                        let mut parts = p.process(&input[..split], at(1.0));
                        parts.extend(p.process(&input[split..], at(1.0)));
                        assert_eq!(parts, whole, "split at {split}");
                    }
                    let mut p = fresh();
                    let bytewise: Vec<u8> = input.iter().flat_map(|b| p.process(&[*b], at(1.0))).collect();
                    assert_eq!(bytewise, whole);
                }
            }
        }
    }
}
