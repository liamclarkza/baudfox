//! The terminal: what goes in, how it is shown, and where in its history it is looked at.

use alacritty_terminal::Term;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::{Config, Osc52, TermMode, color};
use alacritty_terminal::vte::ansi::{ClearMode, CursorStyle, Handler, Processor, Timeout};

use crate::notice;
use crate::outbox::{Events, Outbox};
use crate::reflow;
use crate::search::Search;
use crate::selection::SelectionUnit;
use crate::style::{self, CursorShape, Palette};

/// The narrowest a terminal gets. Anything less holds neither a wide character nor a notice.
pub const MIN_COLUMNS: usize = 4;

/// Bytes are parsed in pieces of this size. After each, lines beyond the scrollback limit are dropped.
const CHUNK: usize = 4096;

/// How far the scrollback may exceed its limit while a chunk is parsed. Because it is never full, its growth
/// tells how far the content has moved, which is what keeps the view and the search in place. It is enough
/// for a chunk of nothing but line feeds.
const SLACK: usize = CHUNK + 256;

/// The most lines kept above the screen, whatever is asked for.
const MAX_SCROLLBACK: usize = 10_000_000;

/// Shows synchronized updates as they come in. Held back, a device that dies within one would leave the
/// terminal frozen.
#[derive(Default)]
struct Immediate;

impl Timeout for Immediate {
    fn set_timeout(&mut self, _: std::time::Duration) {}
    fn clear_timeout(&mut self) {}
    fn pending_timeout(&self) -> bool {
        false
    }
}

struct Size {
    columns: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

/// Modes the device has set that change what the app sends to it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modes {
    /// Arrows, Home and End send their application forms.
    pub application_cursor: bool,
    /// Pasted text is sent between markers.
    pub bracketed_paste: bool,
    /// A full-screen program has the screen. There is no scrollback while it does.
    pub alternate_screen: bool,
}

/// A terminal emulator with its scrollback, selection and search.
///
/// All methods run on the caller's thread. Those whose cost depends on the size of the scrollback say so;
/// the others are cheap enough to call between two frames.
pub struct Terminal {
    pub(crate) term: Term<Outbox>,
    parser: Processor<Immediate>,
    outbox: Outbox,
    palette: Option<Palette>,
    cursor_style: CursorStyle,
    scrollback: usize,
    /// The number of the screen's first row, counting all rows since the beginning. Numbers stay with their
    /// rows as these move into the scrollback. When lines are broken again for a new width they name other
    /// rows, and what was remembered by number is forgotten.
    pub(crate) top: i64,
    /// The size of the scrollback when last looked at; `None` when it has since changed in an unknown way,
    /// which happens to the normal screen while a full-screen program has the other.
    history: Option<usize>,
    /// Set when the emulator has broken the normal screen's lines for a new width and `reflow` has not followed
    /// yet: the size of the scrollback before that.
    reflowed: Option<usize>,
    notices: u64,
    last_byte: u8,
    pub(crate) search: Option<Search>,
    pub(crate) selection_unit: Option<SelectionUnit>,
    generation: u64,
}

impl Terminal {
    /// `scrollback` is the number of lines kept above the screen.
    pub fn new(columns: usize, rows: usize, scrollback: usize) -> Self {
        let outbox = Outbox::default();
        let scrollback = scrollback.min(MAX_SCROLLBACK);
        let size = Size { columns: columns.max(MIN_COLUMNS), rows: rows.max(1) };
        let cursor_style = CursorStyle::default();
        Self {
            term: Term::new(config(scrollback, cursor_style), &size, outbox.clone()),
            parser: Processor::new(),
            outbox,
            palette: None,
            cursor_style,
            scrollback,
            top: 0,
            history: Some(0),
            reflowed: None,
            notices: 0,
            last_byte: 0,
            search: None,
            selection_unit: None,
            generation: 0,
        }
    }

    // MARK: Input

    /// Shows bytes as they come from the device, after the session's own processing. Sequences and characters
    /// may be split between calls anywhere. A megabyte takes some ten milliseconds.
    pub fn feed(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        for chunk in bytes.chunks(CHUNK) {
            if self.search.is_some() && self.may_erase_scrollback(chunk) {
                self.forget_positions();
            }
            self.last_byte = chunk.last().copied().unwrap_or_default();
            self.change(|parser, term| {
                // Each J may be the end of a sequence that clears the screen.
                for piece in chunk.split_inclusive(|&byte| byte == b'J') {
                    parser.advance(term, piece);
                    if piece.ends_with(b"J") {
                        notice::after_erasing(term);
                    }
                }
            });
            self.outbox.answer(self.palette.as_ref(), self.term.colors());
        }
        self.touch();
    }

    /// Whether the bytes could hold "erase scrollback" or "reset", after which row numbers would be reused.
    fn may_erase_scrollback(&self, bytes: &[u8]) -> bool {
        let erases = |pair: [u8; 2]| pair == *b"3J" || pair == *b"\x1bc";
        bytes.first().is_some_and(|&first| erases([self.last_byte, first]))
            || bytes.windows(2).any(|pair| erases([pair[0], pair[1]]))
    }

    /// Shows a message of the app's own, apart from the device's output: the snapshot reports its block. It goes
    /// below everything on the screen, also when the device was in the middle of a line. What the device had
    /// set for its own text stays set, except that a scrolling region ends.
    ///
    /// First tell the session's receive processing that a line ends here, and [`feed`](Self::feed) what it
    /// returns for that, as [`Receiver::line_ended`](crate::Receiver::line_ended) does in a replay. If the device
    /// stopped within an escape sequence, output after the notice would otherwise be taken for the rest of it.
    pub fn notice(&mut self, text: &str) {
        self.notices += 1;
        let serial = self.notices;
        self.change(|_, term| notice::write(term, text, serial));
        self.touch();
    }

    /// Clears the screen. What was on it stays in the scrollback. As before a [`notice`](Self::notice), first
    /// feed what the receive processing returns for the end of the line.
    pub fn clear_screen(&mut self) {
        self.change(|_, term| clear(term));
        self.scroll_to_bottom();
        self.touch();
    }

    /// Clears the screen and the scrollback. As before a [`notice`](Self::notice), first feed what the receive
    /// processing returns for the end of the line.
    pub fn clear_scrollback(&mut self) {
        let term = &mut self.term;
        if term.mode().contains(TermMode::ALT_SCREEN) {
            // The scrollback belongs to the other screen. Coming back here empties this one, as it should be.
            let cursor = term.grid().cursor.clone();
            term.swap_alt();
            term.clear_screen(ClearMode::Saved);
            term.swap_alt();
            term.grid_mut().cursor = cursor;
            self.history = None;
        }
        clear(&mut self.term);
        self.term.clear_screen(ClearMode::Saved);
        self.forget_positions();
        self.change(|_, _| ());
        self.touch();
    }

    /// Puts the emulator back to its initial state and empties it, scrollback included. Recovers from a device
    /// that left it in a strange one. The receive processing has to start over as well.
    pub fn reset(&mut self) {
        self.parser = Processor::new();
        self.term.reset_state();
        for index in 0..color::COUNT {
            self.term.reset_color(index);
        }
        self.outbox.reset_title();
        self.history = None;
        self.change(|_, _| ());
        self.touch();
    }

    /// Runs `show`, which is to show the history again, on a terminal that was just reset. What the device asks
    /// for in it is not answered again, and its bells stay silent. The place scrolled back to is kept as far
    /// as the new content allows.
    pub fn replay(&mut self, show: impl FnOnce(&mut Self)) {
        let offset = self.term.grid().display_offset();
        self.outbox.mute(true);
        self.reset();
        show(self);
        self.outbox.mute(false);
        self.set_offset(offset);
        self.touch();
    }

    // MARK: Size and settings

    pub fn columns(&self) -> usize {
        self.term.columns()
    }

    pub fn rows(&self) -> usize {
        self.term.screen_lines()
    }

    /// Changes the size. A change of width breaks all lines again, the scrollback's too, which takes time in
    /// proportion to it (about 10 ms for 10,000 lines, a second for 500,000) and ends the selection. While a
    /// window is dragged to another size, wait for it to rest when the scrollback is large.
    pub fn resize(&mut self, columns: usize, rows: usize) {
        let (columns, rows) = (columns.max(MIN_COLUMNS), rows.max(1));
        let history = self.history;
        // One after the other, so that each change of the scrollback's size has one reason.
        if rows != self.rows() {
            self.resize_rows(rows);
        }
        if columns != self.columns() {
            self.resize_columns(columns, history);
        }
    }

    fn resize_rows(&mut self, rows: usize) {
        self.term.resize(Size { columns: self.columns(), rows });
        if self.modes().alternate_screen {
            self.history = None;
        } else {
            // Rows went into the scrollback or came out of it, and kept their numbers.
            let history = self.term.grid().history_size();
            self.top += history as i64 - self.history.unwrap_or(history) as i64;
            self.history = Some(history);
        }
        self.settle(self.term.grid().display_offset());
        self.touch();
    }

    /// `hidden` is the size the scrollback had when it was last in sight.
    fn resize_columns(&mut self, columns: usize, hidden: Option<usize>) {
        // While a full-screen program runs, the scrollback's size is known only from before.
        let history = match hidden {
            _ if !self.modes().alternate_screen => self.term.grid().history_size(),
            Some(hidden) => hidden,
            None => usize::MAX,
        };
        self.term.resize(Size { columns, rows: self.rows() });
        self.reflowed.get_or_insert(history);
        self.history = None;
        self.settle(self.term.grid().display_offset());
        self.touch();
    }

    /// Changes the number of lines kept above the screen. Lines beyond it are gone at once.
    pub fn set_scrollback(&mut self, lines: usize) {
        self.scrollback = lines.min(MAX_SCROLLBACK);
        self.configure();
    }

    pub fn scrollback(&self) -> usize {
        self.scrollback
    }

    /// The cursor shown until the device chooses another.
    pub fn set_cursor_style(&mut self, shape: CursorShape, blinking: bool) {
        self.cursor_style = CursorStyle { shape: style::emulators(shape), blinking };
        self.configure();
    }

    /// The colours in use, for a device that asks for them. Without a palette it gets no answer.
    pub fn set_palette(&mut self, palette: Palette) {
        self.palette = Some(palette);
    }

    fn configure(&mut self) {
        self.term.set_options(config(self.scrollback, self.cursor_style));
        self.change(|_, _| ());
        self.touch();
    }

    pub fn modes(&self) -> Modes {
        let mode = self.term.mode();
        Modes {
            application_cursor: mode.contains(TermMode::APP_CURSOR),
            bracketed_paste: mode.contains(TermMode::BRACKETED_PASTE),
            alternate_screen: mode.contains(TermMode::ALT_SCREEN),
        }
    }

    /// Sets the modes that decide what is sent, for a replay that no longer holds what set them.
    pub(crate) fn restore_modes(&mut self, modes: Modes) {
        use alacritty_terminal::vte::ansi::{NamedPrivateMode as Named, PrivateMode};
        for (mode, on) in
            [(Named::CursorKeys, modes.application_cursor), (Named::BracketedPaste, modes.bracketed_paste)]
        {
            if on {
                self.term.set_private_mode(PrivateMode::Named(mode));
            }
        }
    }

    // MARK: Output

    /// Bells and title changes since the last call.
    pub fn take_events(&mut self) -> Events {
        self.outbox.take_events()
    }

    /// Bytes the device has asked for and is to be sent, such as the cursor position.
    pub fn take_answers(&mut self) -> Vec<u8> {
        self.outbox.take_answers()
    }

    /// Changes whenever a new snapshot could differ from the last one.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    // MARK: Scrolling

    /// Scrolls towards older lines, or newer ones when negative. While scrolled back, the view stays on the
    /// same lines as output arrives.
    pub fn scroll_lines(&mut self, lines: i32) {
        self.scroll(Scroll::Delta(lines));
    }

    /// Scrolls by whole screens, towards older lines when positive.
    pub fn scroll_pages(&mut self, pages: i32) {
        self.scroll(Scroll::Delta(pages.saturating_mul(self.rows() as i32)));
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll(Scroll::Top);
    }

    pub fn scroll_to_bottom(&mut self) {
        self.scroll(Scroll::Bottom);
    }

    /// Scrolls so that the given line is the first in view, counting from the oldest. For a scrollbar; see
    /// [`ScrollPosition`](crate::ScrollPosition).
    pub fn scroll_to_line(&mut self, line: usize) {
        self.set_offset(self.term.grid().history_size().saturating_sub(line));
    }

    fn scroll(&mut self, scroll: Scroll) {
        let grid = self.term.grid_mut();
        let before = grid.display_offset();
        // The emulator adds the offset without a check for overflow.
        let scroll = match scroll {
            Scroll::Delta(lines) => Scroll::Delta(lines.clamp(-(before as i32), grid.history_size() as i32)),
            other => other,
        };
        grid.scroll_display(scroll);
        if grid.display_offset() != before {
            self.touch();
        }
    }

    /// Shows the screen from `offset` rows back.
    pub(crate) fn set_offset(&mut self, offset: usize) {
        let current = self.term.grid().display_offset() as i32;
        self.scroll(Scroll::Delta(offset as i32 - current));
    }

    // MARK: Keeping track

    pub(crate) fn touch(&mut self) {
        self.generation += 1;
    }

    /// Makes a change that can move rows into the scrollback, and keeps the view where it is.
    fn change(&mut self, action: impl FnOnce(&mut Processor<Immediate>, &mut Term<Outbox>)) {
        let alternate = self.modes().alternate_screen;
        let offset = self.term.grid().display_offset();
        action(&mut self.parser, &mut self.term);
        if self.modes().alternate_screen != alternate {
            if let Some(search) = &mut self.search {
                search.leave();
            }
            // The other screen has kept its own place.
            let offset = self.term.grid().display_offset();
            self.settle_after_growth(offset, false);
        } else {
            self.settle_after_growth(offset, true);
        }
    }

    /// Follows the growth of the scrollback. `offset` is where the view was; it moves along when `follow` is set.
    fn settle_after_growth(&mut self, offset: usize, follow: bool) {
        let mut offset = offset;
        if !self.modes().alternate_screen {
            let history = self.term.grid().history_size();
            match self.history {
                Some(before) if before <= history => {
                    let growth = history - before;
                    self.top += growth as i64;
                    if follow && offset > 0 {
                        offset += growth;
                    }
                    if history >= self.scrollback + SLACK {
                        // Full after all, so it may have moved further than it grew.
                        self.forget_positions();
                    }
                }
                _ => {
                    self.history = None;
                    offset = self.term.grid().display_offset();
                }
            }
        }
        self.settle(offset);
    }

    /// Brings the scrollback within its limit, the notices to the terminal's width and the view into range.
    fn settle(&mut self, offset: usize) {
        let offset = if self.modes().alternate_screen { 0 } else { self.settle_normal_screen(offset) };
        let current = self.term.grid().display_offset() as i32;
        self.term.grid_mut().scroll_display(Scroll::Delta(offset as i32 - current));
    }

    fn settle_normal_screen(&mut self, mut offset: usize) -> usize {
        if self.history.is_none() {
            self.forget_positions();
        }
        if let Some(history) = self.reflowed.take() {
            let grid = self.term.grid_mut();
            grid.scroll_display(Scroll::Delta(offset as i32 - grid.display_offset() as i32));
            reflow::finish(grid, history);
            offset = grid.display_offset();
        }
        let (scrollback, grid) = (self.scrollback, self.term.grid_mut());
        if grid.history_size() > scrollback {
            grid.update_history(scrollback);
        }
        grid.update_history(scrollback + SLACK);
        let history = grid.history_size();
        self.history = Some(history);
        if let Some(search) = &mut self.search {
            search.trim(self.term.grid(), self.top);
        }
        offset.min(history)
    }

    /// Rows can no longer be told by their numbers, or their text has changed.
    fn forget_positions(&mut self) {
        if let Some(search) = &mut self.search {
            search.forget();
        }
    }
}

fn config(scrollback: usize, cursor_style: CursorStyle) -> Config {
    Config {
        scrolling_history: scrollback + SLACK,
        default_cursor_style: cursor_style,
        // The clipboard is the user's. A device neither writes nor reads it.
        osc52: Osc52::Disabled,
        ..Config::default()
    }
}

fn clear(term: &mut Term<Outbox>) {
    // Empty rows get the background the device has set, which is not meant for these.
    let template = std::mem::take(&mut term.grid_mut().cursor.template);
    term.clear_screen(ClearMode::All);
    notice::keep_space_below(term);
    let cursor = &mut term.grid_mut().cursor;
    cursor.template = template;
    cursor.point = Point::new(Line(0), Column(0));
    cursor.input_needs_wrap = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Color, Rgb, Underline};

    fn texts(terminal: &Terminal) -> Vec<String> {
        terminal.snapshot().lines.into_iter().map(|line| line.text).collect()
    }

    fn numbered(scrollback: usize, lines: std::ops::Range<usize>) -> Terminal {
        let mut terminal = Terminal::new(20, 4, scrollback);
        feed_numbers(&mut terminal, lines);
        terminal
    }

    fn feed_numbers(terminal: &mut Terminal, lines: std::ops::Range<usize>) {
        let text: String = lines.map(|number| format!("{number}\r\n")).collect();
        terminal.feed(text.as_bytes());
    }

    #[test]
    fn sequences_and_characters_may_be_split_anywhere() {
        let bytes =
            "a\x1b[1;38;5;208m端e\u{301}\x1b]8;;http://x.y\x1b\\link\x1b]8;;\x1b\\\x1b[4:3mz\r\n\u{1F600}".as_bytes();
        let mut whole = Terminal::new(20, 4, 10);
        whole.feed(bytes);
        let expected = whole.snapshot();
        assert_eq!(expected.lines[0].text, "a端e\u{301}linkz");
        assert_eq!(expected.lines[0].runs.last().unwrap().style.underline, Underline::Curly);
        assert_eq!(expected.links.len(), 1);
        for split in 1..bytes.len() {
            let mut terminal = Terminal::new(20, 4, 10);
            terminal.feed(&bytes[..split]);
            terminal.feed(&bytes[split..]);
            assert_eq!(terminal.snapshot().lines, expected.lines, "split at {split}");
        }
        let mut terminal = Terminal::new(20, 4, 10);
        bytes.chunks(1).for_each(|byte| terminal.feed(byte));
        assert_eq!(terminal.snapshot().lines, expected.lines);
    }

    #[test]
    fn runs_hold_the_style_and_the_place_of_their_characters() {
        let mut terminal = Terminal::new(20, 2, 0);
        terminal.feed("ab\x1b[31;1mcd端x\u{301}\x1b[0;44m \x1b[0m  \x1b[38;2;1;2;3mz".as_bytes());
        let line = terminal.snapshot().lines.remove(0);
        let runs: Vec<_> = line
            .runs
            .iter()
            .map(|run| (run.columns.clone(), &line.text[run.text.clone()], run.cell_width, run.combined))
            .collect();
        assert_eq!(
            runs,
            [
                (0..2, "ab", 1, false),
                (2..4, "cd", 1, false),
                (4..6, "端", 2, false),
                (6..7, "x\u{301}", 1, true),
                (7..8, " ", 1, false),
                (8..10, "  ", 1, false),
                (10..11, "z", 1, false),
            ]
        );
        assert_eq!(line.runs[1].style.foreground, Color::Indexed(1));
        assert!(line.runs[1].style.bold && !line.runs[0].style.bold);
        assert_eq!(line.runs[4].style.background, Color::Indexed(4));
        assert_eq!(line.runs[6].style.foreground, Color::Rgb(Rgb(1, 2, 3)));
    }

    #[test]
    fn lines_reflow_and_come_back_the_same() {
        let mut terminal = Terminal::new(12, 6, 100);
        terminal.feed("0123456789abcdef\r\n端末端末端末x\r\nend".as_bytes());
        let before = texts(&terminal);
        assert_eq!(before[..5], ["0123456789ab", "cdef", "端末端末端末", "x", "end"]);
        terminal.resize(5, 6);
        assert_eq!(texts(&terminal), ["abcde", "f", "端末", "端末", "端末x", "end"]);
        terminal.resize(30, 6);
        assert_eq!(texts(&terminal)[..3], ["0123456789abcdef", "端末端末端末x", "end"]);
        terminal.resize(12, 6);
        assert_eq!(texts(&terminal), before);
        assert_eq!(terminal.snapshot().cursor.unwrap().column, 3);
    }

    #[test]
    fn the_view_follows_output_only_at_the_bottom() {
        let mut terminal = numbered(1000, 0..50);
        assert_eq!(texts(&terminal), ["47", "48", "49", ""]);
        terminal.scroll_lines(10);
        assert_eq!(texts(&terminal), ["37", "38", "39", "40"]);
        feed_numbers(&mut terminal, 50..500);
        assert_eq!(texts(&terminal), ["37", "38", "39", "40"]);
        terminal.notice("hello");
        assert_eq!(texts(&terminal), ["37", "38", "39", "40"]);
        assert!(terminal.snapshot().cursor.is_none());
        terminal.scroll_to_bottom();
        feed_numbers(&mut terminal, 500..502);
        assert_eq!(texts(&terminal), ["", "500", "501", ""]);
    }

    #[test]
    fn the_view_stays_when_a_region_of_the_screen_scrolls() {
        let mut terminal = numbered(1000, 0..6);
        terminal.scroll_lines(2);
        terminal.feed(b"\x1b[2;4r\x1b[4;1H");
        terminal.feed(&b"\n".repeat(500));
        assert_eq!(texts(&terminal)[..2], ["1", "2"]);
        assert_eq!(terminal.snapshot().scroll.first_line, 1);
    }

    #[test]
    fn the_scrollback_keeps_to_its_limit() {
        let mut terminal = numbered(100, 0..10_000);
        let scroll = terminal.snapshot().scroll;
        assert_eq!((scroll.total_lines, scroll.first_line, scroll.below()), (104, 100, 0));
        terminal.scroll_to_top();
        assert_eq!(texts(&terminal)[0], "9897");
        terminal.set_scrollback(10);
        assert_eq!(terminal.snapshot().scroll.total_lines, 14);
        terminal.scroll_to_top();
        assert_eq!(texts(&terminal)[0], "9987");
        terminal.set_scrollback(0);
        feed_numbers(&mut terminal, 0..10);
        terminal.scroll_to_top();
        assert_eq!(texts(&terminal), ["7", "8", "9", ""]);
    }

    #[test]
    fn scrolls_by_lines_pages_and_to_a_line() {
        let mut terminal = numbered(100, 0..40);
        terminal.scroll_pages(2);
        assert_eq!(terminal.snapshot().scroll.below(), 8);
        terminal.scroll_lines(i32::MAX);
        assert_eq!(terminal.snapshot().scroll.first_line, 0);
        terminal.scroll_to_line(5);
        assert_eq!(texts(&terminal)[0], "5");
        terminal.scroll_to_line(usize::MAX);
        assert_eq!(terminal.snapshot().scroll.below(), 0);
        terminal.scroll_pages(i32::MIN);
        assert_eq!(terminal.snapshot().scroll.below(), 0);
    }

    #[test]
    fn the_generation_changes_only_when_something_may_look_different() {
        let mut terminal = numbered(100, 0..40);
        let before = terminal.generation();
        terminal.feed(b"");
        terminal.scroll_to_bottom();
        terminal.clear_selection();
        terminal.clear_search();
        terminal.resize(20, 4);
        assert_eq!(terminal.generation(), before);
        terminal.feed(b"x");
        assert_ne!(terminal.generation(), before);
    }

    #[test]
    fn clearing_the_screen_keeps_the_scrollback_and_clearing_that_keeps_nothing() {
        let mut terminal = numbered(100, 0..10);
        terminal.feed(b"\x1b[44m");
        terminal.clear_screen();
        assert_eq!(texts(&terminal), ["", "", "", ""]);
        assert_eq!(terminal.snapshot().scroll.first_line, 10);
        terminal.scroll_to_top();
        assert_eq!(texts(&terminal)[0], "0");
        terminal.clear_scrollback();
        terminal.feed(b"x");
        assert_eq!(texts(&terminal), ["x", "", "", ""]);
        assert_eq!(terminal.snapshot().scroll.total_lines, 4);
    }

    #[test]
    fn the_scrollback_can_be_cleared_behind_a_full_screen_program() {
        let mut terminal = numbered(100, 0..10);
        terminal.feed(b"\x1b[?1049hmenu");
        assert_eq!(terminal.snapshot().scroll.total_lines, 4);
        terminal.clear_scrollback();
        assert!(terminal.modes().alternate_screen);
        terminal.feed(b"\x1b[?1049l");
        assert_eq!(terminal.snapshot().scroll.total_lines, 4);
    }

    #[test]
    fn a_reset_undoes_whatever_the_device_did() {
        let mut terminal = numbered(100, 0..10);
        terminal.feed(b"\x1b]2;title\x07\x1b[?1049h\x1b[?25l\x1b(0\x1b[2;3r\x1b[?1;2004h\x1b]4;1;#102030\x07\x1b[31m\x1b]0;unfinished");
        assert_eq!(terminal.take_events().title.as_deref(), Some("title"));
        terminal.reset();
        assert_eq!(terminal.take_events().title.as_deref(), Some(""));
        assert_eq!(terminal.modes(), Modes::default());
        terminal.feed(b"q\x1b[31mq");
        let snapshot = terminal.snapshot();
        assert_eq!(snapshot.lines[0].text, "qq");
        assert_eq!(snapshot.lines[0].runs[1].style.foreground, Color::Indexed(1));
        assert!(snapshot.cursor.is_some());
        assert_eq!(snapshot.scroll.total_lines, 4);
    }

    #[test]
    fn answers_are_queued_for_the_device() {
        let mut terminal = Terminal::new(20, 5, 10);
        terminal.feed(b"ab\r\nc\x1b[6n\x1b[5n\x1b[c\x1b]11;?\x07");
        assert_eq!(terminal.take_answers(), b"\x1b[2;2R\x1b[0n\x1b[?6c");
        assert!(terminal.take_answers().is_empty());
        let palette = Palette {
            foreground: Rgb(1, 2, 3),
            background: Rgb(0x1f, 0, 0xff),
            cursor: Rgb(0, 0, 0),
            ansi: [Rgb(7, 7, 7); 16],
        };
        terminal.set_palette(palette);
        terminal.feed(b"\x1b]11;?\x07\x1b]4;16;?\x07\x1b]4;3;rgb:01/02/03\x07\x1b]4;3;?\x07");
        assert_eq!(
            String::from_utf8(terminal.take_answers()).unwrap(),
            "\x1b]11;rgb:1f1f/0000/ffff\x07\x1b]4;16;rgb:0000/0000/0000\x07\x1b]4;3;rgb:0101/0202/0303\x07"
        );
    }

    #[test]
    fn answers_do_not_pile_up_without_end() {
        let mut terminal = Terminal::new(20, 5, 10);
        terminal.feed(&b"\x1b[6n".repeat(100_000));
        assert!(terminal.take_answers().len() <= 64 * 1024);
    }

    #[test]
    fn the_clipboard_is_out_of_the_devices_reach() {
        let mut terminal = Terminal::new(20, 5, 10);
        terminal.feed(b"\x1b]52;c;aGVsbG8=\x07\x1b]52;c;?\x07ok");
        assert!(terminal.take_answers().is_empty());
        assert_eq!(terminal.take_events(), Events::default());
        assert_eq!(texts(&terminal)[0], "ok");
    }

    #[test]
    fn events_tell_of_bells_and_changes_of_the_title() {
        let mut terminal = Terminal::new(20, 5, 10);
        terminal.feed(b"\x07\x07\x1b]2;one\x07");
        assert_eq!(terminal.take_events(), Events { bell: true, title: Some("one".into()) });
        terminal.feed(b"\x1b]2;one\x07");
        terminal.set_cursor_style(CursorShape::Bar, true);
        assert_eq!(terminal.take_events(), Events::default());
    }

    #[test]
    fn the_cursor_has_the_chosen_shape_until_the_device_changes_it() {
        let mut terminal = Terminal::new(20, 5, 10);
        terminal.set_cursor_style(CursorShape::Bar, true);
        let cursor = |terminal: &Terminal| terminal.snapshot().cursor.map(|cursor| (cursor.shape, cursor.blinking));
        assert_eq!(cursor(&terminal), Some((CursorShape::Bar, true)));
        terminal.feed(b"\x1b[4 q");
        assert_eq!(cursor(&terminal), Some((CursorShape::Underline, false)));
        terminal.feed(b"\x1b[0 q");
        assert_eq!(cursor(&terminal), Some((CursorShape::Bar, true)));
        terminal.feed(b"\x1b[?25l");
        assert_eq!(cursor(&terminal), None);
        terminal.feed("\x1b[?25h端\x1b[2D".as_bytes());
        assert_eq!(terminal.snapshot().cursor.map(|cursor| (cursor.column, cursor.width)), Some((0, 2)));
    }

    #[test]
    fn a_terminal_can_be_moved_to_another_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<Terminal>();
        assert_send::<crate::Snapshot>();
    }

    #[test]
    fn modes_follow_the_device() {
        let mut terminal = Terminal::new(20, 5, 10);
        terminal.feed(b"\x1b[?1h\x1b[?2004h");
        assert_eq!(
            terminal.modes(),
            Modes { application_cursor: true, bracketed_paste: true, alternate_screen: false }
        );
    }

    #[test]
    fn an_unfinished_synchronized_update_is_shown() {
        let mut terminal = Terminal::new(20, 5, 10);
        terminal.feed(b"\x1b[?2026hshown");
        assert_eq!(texts(&terminal)[0], "shown");
    }
}
