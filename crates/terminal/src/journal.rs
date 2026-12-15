//! What a terminal was shown, kept so that it can be shown again after a change of settings: turning
//! timestamps on puts them on the lines that are already there.

use std::collections::VecDeque;
use std::time::SystemTime;

use crate::terminal::Terminal;

/// Bytes kept for each line of scrollback, as most lines are shorter.
const BYTES_PER_LINE: usize = 128;
const MIN_BYTES: usize = 4 << 20;
const MAX_BYTES: usize = 64 << 20;

/// The oldest output is dropped a block at a time.
const BLOCK: usize = 64 * 1024;

/// What an entry counts for besides its bytes, so that many short ones are bounded too.
const ENTRY_COST: usize = std::mem::size_of::<Entry>();

/// The session's processing of what it receives, between the raw bytes and the terminal.
pub trait Receiver {
    /// Starts over as after connecting, with elapsed timestamps counted from `origin`.
    fn restart(&mut self, origin: SystemTime);
    /// What the terminal is to show for bytes received at a time.
    fn received(&mut self, bytes: &[u8], at: SystemTime) -> Vec<u8>;
    /// What the terminal is to show for bytes sent with local echo on.
    fn echoed(&mut self, bytes: &[u8]) -> Vec<u8>;
    /// A notice or an empty screen follows, so what is received next is at the start of a line. Gives what the
    /// terminal is to show before that: the end of the line, and whatever makes it give up an escape sequence
    /// that was cut short.
    fn line_ended(&mut self) -> Vec<u8>;
    /// Elapsed timestamps count from `origin` on.
    fn restart_timestamps(&mut self, origin: SystemTime);
}

enum Entry {
    Received { at: SystemTime, length: usize },
    Echoed { length: usize },
    Notice(Box<str>),
    ClearedScreen,
    RestartedTimestamps(SystemTime),
}

#[derive(Default)]
struct Block {
    entries: Vec<Entry>,
    bytes: Vec<u8>,
    cost: usize,
}

/// Everything a terminal was shown, in order, up to a limit that suits its scrollback.
///
/// The session records each thing as it does it to the [`Terminal`]. Clearing the scrollback empties the
/// journal: nothing from before may come back.
pub struct Journal {
    blocks: VecDeque<Block>,
    cost: usize,
    limit: usize,
    /// What elapsed timestamps count from at the start of the journal.
    origin: SystemTime,
    trimmed: bool,
}

impl Journal {
    /// `scrollback` is the terminal's, in lines. `origin` is what elapsed timestamps count from.
    pub fn new(scrollback: usize, origin: SystemTime) -> Self {
        Self { blocks: VecDeque::new(), cost: 0, limit: limit(scrollback), origin, trimmed: false }
    }

    /// Follows a change of the terminal's scrollback. A lower limit applies at once.
    pub fn set_scrollback(&mut self, lines: usize) {
        self.limit = limit(lines);
        self.trim();
    }

    /// Raw bytes, as they came from the device.
    pub fn received(&mut self, bytes: &[u8], at: SystemTime) {
        if let Some(block) = self.blocks.back_mut()
            && let Some(Entry::Received { at: last, length }) = block.entries.last_mut()
            && *last == at
            && block.bytes.len() < BLOCK
        {
            *length += bytes.len();
            block.bytes.extend_from_slice(bytes);
            block.cost += bytes.len();
            self.cost += bytes.len();
            self.trim();
        } else if !bytes.is_empty() {
            self.record(Entry::Received { at, length: bytes.len() }, bytes);
        }
    }

    /// Bytes that were sent and shown by local echo.
    pub fn echoed(&mut self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.record(Entry::Echoed { length: bytes.len() }, bytes);
        }
    }

    pub fn notice(&mut self, text: &str) {
        self.record(Entry::Notice(text.into()), &[]);
    }

    /// [`Terminal::clear_screen`] was called.
    pub fn cleared_screen(&mut self) {
        self.record(Entry::ClearedScreen, &[]);
    }

    /// Elapsed timestamps count from `origin` on.
    pub fn restarted_timestamps(&mut self, origin: SystemTime) {
        self.record(Entry::RestartedTimestamps(origin), &[]);
    }

    /// [`Terminal::reset`] was called, with elapsed timestamps counted from `origin` after it. What came before
    /// is gone from the terminal, so it is forgotten here too.
    pub fn reset(&mut self, origin: SystemTime) {
        self.clear(origin);
    }

    /// Forgets everything, when the scrollback is cleared.
    pub fn clear(&mut self, origin: SystemTime) {
        self.blocks.clear();
        self.cost = 0;
        self.origin = origin;
        self.trimmed = false;
    }

    /// Whether the oldest output has been dropped. A replay then begins with a notice that says so.
    pub fn is_trimmed(&self) -> bool {
        self.trimmed
    }

    /// Resets the terminal and shows it everything again. Afterwards `receiver` is in the state to go on with
    /// what is received next. Questions in the old output are not answered again and its bells stay silent.
    ///
    /// Blocks the caller for as long as the output takes to parse, some 15 ms for a megabyte: 60 ms at most
    /// with a scrollback of 10,000 lines, and over a second with one of 500,000.
    pub fn replay(&self, terminal: &mut Terminal, receiver: &mut impl Receiver) {
        let modes = terminal.modes();
        terminal.replay(|terminal| {
            receiver.restart(self.origin);
            if self.trimmed {
                // What set them may be among what was dropped.
                terminal.restore_modes(modes);
                terminal.notice("Older output is no longer available");
            }
            for block in &self.blocks {
                block.replay(terminal, receiver);
            }
        });
    }

    fn record(&mut self, entry: Entry, bytes: &[u8]) {
        let cost = bytes.len() + ENTRY_COST + if let Entry::Notice(text) = &entry { text.len() } else { 0 };
        if self.blocks.back().is_none_or(|block| block.cost + cost > BLOCK) {
            self.blocks.push_back(Block::default());
        }
        if let Some(block) = self.blocks.back_mut() {
            block.entries.push(entry);
            block.bytes.extend_from_slice(bytes);
            block.cost += cost;
            self.cost += cost;
        }
        self.trim();
    }

    fn trim(&mut self) {
        while self.cost > self.limit && self.blocks.len() > 1 {
            let Some(block) = self.blocks.pop_front() else { break };
            self.cost -= block.cost;
            self.trimmed = true;
            for entry in block.entries {
                if let Entry::RestartedTimestamps(origin) = entry {
                    self.origin = origin;
                }
            }
        }
    }
}

impl Block {
    fn replay(&self, terminal: &mut Terminal, receiver: &mut impl Receiver) {
        let mut bytes = &self.bytes[..];
        let mut take = |length: usize| {
            let (taken, rest) = bytes.split_at(length.min(bytes.len()));
            bytes = rest;
            taken
        };
        for entry in &self.entries {
            match entry {
                Entry::Received { at, length } => terminal.feed(&receiver.received(take(*length), *at)),
                Entry::Echoed { length } => terminal.feed(&receiver.echoed(take(*length))),
                Entry::Notice(text) => {
                    terminal.feed(&receiver.line_ended());
                    terminal.notice(text);
                }
                Entry::ClearedScreen => {
                    terminal.feed(&receiver.line_ended());
                    terminal.clear_screen();
                }
                Entry::RestartedTimestamps(origin) => receiver.restart_timestamps(*origin),
            }
        }
    }
}

fn limit(scrollback: usize) -> usize {
    scrollback.saturating_mul(BYTES_PER_LINE).clamp(MIN_BYTES, MAX_BYTES)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    /// Puts the milliseconds since the origin before each line, or nothing.
    struct Lines {
        stamps: bool,
        origin: SystemTime,
        at_start: bool,
    }

    impl Lines {
        fn new(stamps: bool) -> Self {
            Self { stamps, origin: SystemTime::UNIX_EPOCH, at_start: true }
        }
    }

    impl Receiver for Lines {
        fn restart(&mut self, origin: SystemTime) {
            *self = Self { origin, ..Self::new(self.stamps) };
        }
        fn received(&mut self, bytes: &[u8], at: SystemTime) -> Vec<u8> {
            let mut out = Vec::new();
            for &byte in bytes {
                if self.at_start && self.stamps {
                    let elapsed = at.duration_since(self.origin).unwrap_or_default().as_millis();
                    out.extend_from_slice(format!("[{elapsed}] ").as_bytes());
                }
                out.push(byte);
                self.at_start = byte == b'\n';
            }
            out
        }
        fn echoed(&mut self, bytes: &[u8]) -> Vec<u8> {
            bytes.to_ascii_uppercase()
        }
        fn line_ended(&mut self) -> Vec<u8> {
            let line_break: &[u8] = if self.at_start { b"\x18" } else { b"\x18\r\n" };
            self.at_start = true;
            line_break.to_vec()
        }
        fn restart_timestamps(&mut self, origin: SystemTime) {
            self.origin = origin;
        }
    }

    fn at(milliseconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_millis(milliseconds)
    }

    /// A session in small: a terminal and the journal of what it was shown.
    struct Session {
        terminal: Terminal,
        journal: Journal,
        receiver: Lines,
    }

    impl Session {
        fn new(scrollback: usize) -> Self {
            Self {
                terminal: Terminal::new(30, 10, scrollback),
                journal: Journal::new(scrollback, at(0)),
                receiver: Lines::new(false),
            }
        }
        fn receive(&mut self, bytes: &[u8], at: SystemTime) {
            self.terminal.feed(&self.receiver.received(bytes, at));
            self.journal.received(bytes, at);
        }
        fn notice(&mut self, text: &str) {
            self.terminal.feed(&self.receiver.line_ended());
            self.terminal.notice(text);
            self.journal.notice(text);
        }
        fn clear_screen(&mut self) {
            self.terminal.feed(&self.receiver.line_ended());
            self.terminal.clear_screen();
            self.journal.cleared_screen();
        }
        fn replay(&mut self, stamps: bool) {
            self.receiver = Lines::new(stamps);
            self.journal.replay(&mut self.terminal, &mut self.receiver);
        }
        fn texts(&self) -> Vec<String> {
            let lines = self.terminal.snapshot().lines.into_iter().map(|line| line.text);
            lines.collect::<Vec<_>>().join("\n").trim_end().lines().map(str::to_owned).collect()
        }
    }

    #[test]
    fn a_replay_with_the_same_settings_shows_the_same() {
        let mut session = Session::new(100);
        session.notice("Connected");
        session.receive(b"one\r\nt\x1b[3", at(1));
        session.receive(b"1mwo", at(2));
        session.notice("Sending break");
        session.receive(b"three\r\n\x1b[?2004h", at(3));
        session.journal.echoed(b"ls");
        session.terminal.feed(b"LS");
        let before = session.terminal.snapshot();
        session.replay(false);
        let after = session.terminal.snapshot();
        assert_eq!((&after.lines, &after.notices, after.cursor), (&before.lines, &before.notices, before.cursor));
        assert!(session.terminal.modes().bracketed_paste);
        // What comes next goes on from where the replay ended.
        session.receive(b"\r\nfour", at(4));
        assert_eq!(session.texts().last().unwrap(), "four");
    }

    #[test]
    fn lines_already_there_get_their_own_timestamps() {
        let mut session = Session::new(100);
        session.receive(b"one\r\ntw", at(5));
        session.receive(b"o\r\n", at(8));
        session.journal.restarted_timestamps(at(10));
        session.receiver.restart_timestamps(at(10));
        session.notice("Timestamps reset");
        session.receive(b"three", at(12));
        session.replay(true);
        assert_eq!(session.texts(), ["[5] one", "[5] two", "", " Timestamps reset", "", "[2] three"]);
        session.replay(false);
        assert_eq!(session.texts(), ["one", "two", "", " Timestamps reset", "", "three"]);
    }

    #[test]
    fn questions_are_not_answered_again_and_bells_stay_silent() {
        let mut session = Session::new(100);
        session.receive(b"\x1b[6n\x07", at(1));
        assert!(!session.terminal.take_answers().is_empty() && session.terminal.take_events().bell);
        session.replay(true);
        assert!(session.terminal.take_answers().is_empty() && !session.terminal.take_events().bell);
        session.receive(b"\x1b[5n\x07", at(2));
        assert!(!session.terminal.take_answers().is_empty() && session.terminal.take_events().bell);
    }

    #[test]
    fn a_cleared_screen_is_cleared_again_and_a_cleared_scrollback_stays_empty() {
        let mut session = Session::new(100);
        session.receive(b"old", at(1));
        session.clear_screen();
        session.receive(b"new", at(2));
        session.replay(true);
        assert_eq!(session.texts(), ["[2] new"]);
        session.terminal.scroll_to_top();
        assert_eq!(session.texts(), ["[1] old", "[2] new"]);
        session.terminal.clear_scrollback();
        session.journal.clear(at(0));
        session.replay(true);
        assert!(session.texts().is_empty());
    }

    #[test]
    fn output_after_a_notice_or_a_clear_shows_although_a_sequence_was_cut_short() {
        for unfinished in ["\x1b]0;tit", "\x1bP1$r", "\x1b_app", "\x1bXsos", "\x1b[3"] {
            let mut session = Session::new(100);
            session.receive(format!("x{unfinished}").as_bytes(), at(1));
            session.notice("Disconnected");
            session.notice("Connected");
            session.receive(format!("boot log\r\nline 2\r\n{unfinished}").as_bytes(), at(2));
            let noticed = ["x", "", " Disconnected", " Connected", "", "boot log", "line 2"];
            assert_eq!(session.texts(), noticed, "{unfinished:?}");
            session.replay(false);
            assert_eq!(session.texts(), noticed, "replayed {unfinished:?}");

            session.clear_screen();
            session.receive(b"menu", at(3));
            assert_eq!(session.texts(), ["menu"], "cleared after {unfinished:?}");
            session.replay(false);
            assert_eq!(session.texts(), ["menu"], "cleared after {unfinished:?}, replayed");
        }
    }

    #[test]
    fn the_view_stays_scrolled_back_through_a_replay() {
        let mut session = Session::new(1000);
        for number in 0..100 {
            session.receive(format!("{number}\r\n").as_bytes(), at(number));
        }
        session.terminal.scroll_lines(50);
        let before = session.texts();
        session.replay(false);
        assert_eq!(session.texts(), before);
    }

    #[test]
    fn the_oldest_output_goes_first_and_a_replay_says_so() {
        let mut session = Session::new(10);
        session.receive(b"\x1b[?2004h", at(0));
        session.journal.restarted_timestamps(at(1000));
        for number in 0..60_000 {
            session.receive(format!("{number:0>98}\r\n").as_bytes(), at(number));
        }
        assert!(session.journal.is_trimmed());
        assert!(session.journal.cost <= MIN_BYTES && session.journal.cost > MIN_BYTES - 2 * BLOCK);
        session.terminal.set_scrollback(200_000);
        session.replay(true);
        assert!(session.terminal.modes().bracketed_paste);
        session.terminal.scroll_to_top();
        assert_eq!(session.texts()[1], " Older output is no longer");
        // The origin that was dropped with the oldest output still counts: lines are numbered by their time.
        let first: String = session.texts()[4..].concat();
        let (stamp, line) = first[1..].split_once("] ").unwrap();
        let (stamp, line): (u64, u64) = (stamp.parse().unwrap(), line[..98].parse().unwrap());
        assert_eq!(stamp, line.saturating_sub(1000));
    }

    #[test]
    fn many_short_entries_are_bounded_too() {
        let mut journal = Journal::new(0, at(0));
        for number in 0..1_000_000 {
            journal.received(b"x", at(number));
        }
        let entries: usize = journal.blocks.iter().map(|block| block.entries.len()).sum();
        assert!(entries * ENTRY_COST <= MIN_BYTES);
        journal.received(&vec![b'y'; MAX_BYTES], at(0));
        assert_eq!(journal.blocks.len(), 1);
    }
}
