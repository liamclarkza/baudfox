//! Messages of the app itself, such as "Connected to ...", shown among the device's output.
//!
//! A notice is text in the grid, so that it scrolls, reflows and is selected with everything else.
//! What tells it from the device's text is a mark on its cells: a hyperlink whose address starts
//! with a control character. A device cannot set one, because a control character ends or is left
//! out of the sequence that sets a hyperlink.
//!
//! The text is written one cell in from the left and kept one cell short of the right edge, with an
//! empty row above and below. The painter draws a rounded block around it that spreads into that space.
//! A notice that directly follows another joins its block.
//!
//! The mark also carries the whole text. When the terminal's width changes, the rows are broken again
//! for the new width (see `reflow`), which keeps the indent; left alone, the emulator would continue at the edge.

use std::mem;

use alacritty_terminal::Term;
use alacritty_terminal::grid::{Dimensions, GridCell, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::{Cell, Flags, Hyperlink};
use alacritty_terminal::vte::ansi::Handler;
use unicode_width::UnicodeWidthChar;

use crate::outbox::Outbox;
use crate::text::{Grid, text_length, zero_width};

const MARK: &str = "\u{1b}notice:";

/// The longest notice, in characters. One that quotes an error from elsewhere must not flood the screen.
const MAX_LENGTH: usize = 2_000;

/// Whether a hyperlink is the mark of a notice.
pub(crate) fn is_mark(link: &Hyperlink) -> bool {
    link.uri().starts_with(MARK)
}

/// The mark on the row's first cell.
fn mark(row: &Row<Cell>) -> Option<Hyperlink> {
    row[Column(0)].extra.as_ref()?;
    row[Column(0)].hyperlink().filter(is_mark)
}

fn text_of(mark: &Hyperlink) -> &str {
    mark.uri().strip_prefix(MARK).unwrap_or_default()
}

/// The columns a notice takes up in this row, from the indent to the end of its text. `None` when the row
/// is not a notice, or the device has written over it.
pub(crate) fn extent(row: &Row<Cell>) -> Option<usize> {
    mark(row)?;
    let mut end = 0;
    for (column, cell) in row[..].iter().enumerate() {
        let marked = cell.extra.is_some() && cell.hyperlink().is_some_and(|link| is_mark(&link));
        if marked {
            end = column + 1;
        } else if !cell.is_empty() {
            return None;
        }
    }
    Some(end)
}

/// What stands between a notice's row and the next one when they are copied: nothing where a word was cut,
/// a space where the text was broken at one, `None` when the next row is not the same notice.
pub(crate) fn joint(row: &Row<Cell>, next: &Row<Cell>) -> Option<&'static str> {
    let (this, other) = (mark(row)?, mark(next)?);
    if this != other {
        return None;
    }
    let cut = [row, next].map(|row| row_text(row).trim().to_owned()).concat();
    Some(if text_of(&this).contains(&cut) { "" } else { " " })
}

fn row_text(row: &Row<Cell>) -> String {
    let mut text = String::new();
    for cell in &row[..] {
        if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            text.push(cell.c);
            text.extend(zero_width(cell));
        }
    }
    text
}

/// Breaks text into rows of at most `width` columns, at spaces where it can.
fn break_text(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    let mut used = 0;
    for word in text.split_whitespace() {
        let length: usize = word.chars().map(columns).sum();
        if used > 0 {
            if used + 1 + length <= width {
                row.push(' ');
                used += 1;
            } else {
                rows.push(mem::take(&mut row));
                used = 0;
            }
        }
        for c in word.chars() {
            if used + columns(c) > width {
                rows.push(mem::take(&mut row));
                used = 0;
            }
            row.push(c);
            used += columns(c);
        }
    }
    rows.push(row);
    rows
}

fn columns(c: char) -> usize {
    c.width().unwrap_or(0)
}

/// The rows that show a notice in a terminal of this width.
fn layout(mark: &Hyperlink, columns_available: usize) -> Vec<Row<Cell>> {
    let width = columns_available.saturating_sub(2).max(2);
    let mut template = Cell::default();
    template.set_hyperlink(Some(mark.clone()));
    let lay = |text: String| {
        let mut row: Row<Cell> = Row::new(columns_available);
        row[Column(0)] = template.clone();
        let mut column = 1;
        for c in text.chars() {
            let width = columns(c);
            if width == 0 {
                row[Column(column - 1)].push_zerowidth(c);
                continue;
            }
            if column + width > columns_available {
                break;
            }
            let cell = &mut row[Column(column)];
            *cell = Cell { c, ..template.clone() };
            if width == 2 {
                cell.flags.insert(Flags::WIDE_CHAR);
                row[Column(column + 1)] = Cell { flags: Flags::WIDE_CHAR_SPACER, ..template.clone() };
            }
            column += width;
        }
        row
    };
    break_text(text_of(mark), width).into_iter().map(lay).collect()
}

/// Writes a notice below everything on the screen and leaves the cursor at the start of the second row after
/// it, outside any scrolling region the device had set. `serial` tells notices with the same text apart.
pub(crate) fn write(term: &mut Term<Outbox>, text: &str, serial: u64) {
    // Control characters would move nothing here and only take up cells.
    let text: String = text.chars().take(MAX_LENGTH).map(|c| if c.is_control() { ' ' } else { c }).collect();
    let mark = Hyperlink::new(Some(serial), format!("{MARK}{text}"));

    // In a region that leaves out the last row, output after the notice would stop scrolling.
    let cursor = term.grid().cursor.point;
    term.set_scrolling_region(1, None);

    // The row that a line break scrolled in has the background the device had set.
    let screen = term.grid_mut();
    let last = cursor.line == screen.bottommost_line();
    if last && cursor.column == 0 && text_length(&screen[cursor.line]) == 0 {
        screen[cursor.line] = Row::new(screen.columns());
    }

    let rows = layout(&mark, screen.columns());
    let clear = |line: Line| line >= screen.topmost_line() && screen[line].is_clear();
    let notice = |line: Line| line >= screen.topmost_line() && extent(&screen[line]).is_some();

    // The first row below the cursor's line and below everything else on the screen. The cursor's own row
    // will do when nothing is on it.
    let used = (cursor.line.0..screen.screen_lines() as i32).map(Line).rev().find(|&line| !clear(line));
    let free = match used {
        Some(line) => line + 1,
        None if cursor.column.0 > 0 => cursor.line + 1,
        None => cursor.line,
    };
    // A block that has left the screen is not added to: it would be cut in two by the edge.
    let mut first = if free > 0 && notice(free - 1) {
        free
    } else if free > 0 && clear(free - 1) && notice(free - 2) {
        free - 1
    } else {
        free + 1
    };
    if free == 0 {
        keep_space_below(term);
    }
    let screen = term.grid_mut();
    // A line that once went on in the row below would take the empty row with it when it is reflowed.
    let above: Line = free - 1;
    if above >= screen.topmost_line() {
        let last = screen.last_column();
        screen[above][last].flags.remove(Flags::WRAPLINE);
    }

    let mut end = first + rows.len() + 1;
    let height = screen.screen_lines() as i32;
    while end >= height {
        scroll(term);
        end -= 1;
        first -= 1;
    }
    let screen = term.grid_mut();
    for (offset, row) in rows.into_iter().enumerate() {
        // Without scrollback, the start of a notice taller than the screen has nowhere to go.
        if first + offset >= screen.topmost_line() {
            screen[first + offset] = row;
        }
    }
    screen.cursor.point.line = end;
    screen.cursor.point.column = Column(0);
    screen.cursor.input_needs_wrap = false;
}

/// Whether the last row of the scrollback is a notice.
fn is_above_screen(term: &Term<Outbox>) -> bool {
    let above = Line(-1);
    above >= term.grid().topmost_line() && extent(&term.grid()[above]).is_some()
}

/// Gives a notice that is the last row of the scrollback an empty row below it there, which clearing the screen
/// leaves behind. What is on the screen stays where it is.
pub(crate) fn keep_space_below(term: &mut Term<Outbox>) {
    if !is_above_screen(term) {
        return;
    }
    scroll(term);
    // The empty row came in at the bottom. Its place is above the rows that moved.
    let grid = term.grid_mut();
    let bottom = grid.bottommost_line();
    let empty = mem::take(&mut grid[bottom]);
    for line in (0..=bottom.0).rev().map(Line) {
        grid[line] = mem::take(&mut grid[line - 1]);
    }
    grid[Line(-1)] = empty;
}

/// Keeps the space below a notice when the device has just cleared the screen. To be called after anything that
/// may have done that.
pub(crate) fn after_erasing(term: &mut Term<Outbox>) {
    let blank = |line: i32| text_length(&term.grid()[Line(line)]) == 0;
    if is_above_screen(term) && (0..term.screen_lines() as i32).all(blank) {
        keep_space_below(term);
    }
}

/// Moves the screen up by a row, into the scrollback.
fn scroll(term: &mut Term<Outbox>) {
    let region = Line(0)..Line(term.screen_lines() as i32);
    term.selection = term.selection.take().and_then(|selection| selection.rotate(term, &region, 1));
    // A row that scrolls in takes the background the device has set, which is not for this one.
    let template = mem::take(&mut term.grid_mut().cursor.template);
    term.grid_mut().scroll_up(&region, 1);
    term.grid_mut().cursor.template = template;
}

/// Rows to be replaced by others.
pub(crate) struct Replacement {
    pub first: Line,
    pub count: usize,
    pub rows: Vec<Row<Cell>>,
}

/// The notices in the grid whose rows do not suit its width, and the rows they should be, from the top.
pub(crate) fn misfits(grid: &Grid) -> Vec<Replacement> {
    let mut found = Vec::new();
    let mut line = grid.topmost_line();
    while line <= grid.bottommost_line() {
        let first = line;
        line += 1;
        let Some(mark) = mark(&grid[first]) else { continue };
        while line <= grid.bottommost_line() && self::mark(&grid[line]).as_ref() == Some(&mark) {
            line += 1;
        }
        let rows = layout(&mark, grid.columns());
        let old = || (first.0..line.0).map(|line| &grid[Line(line)]);
        if rows.iter().eq(old()) {
            continue;
        }
        // What the device has erased or written over stays that way, and so does a notice of which part
        // has gone off the top.
        let letters = |text: String| text.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let whole = old().all(|row| extent(row).is_some())
            && letters(old().map(row_text).collect()) == letters(text_of(&mark).to_owned());
        if whole {
            found.push(Replacement { first, count: (line - first).0 as usize, rows });
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshot::{NoticeBlock, Snapshot};
    use crate::terminal::Terminal;

    fn terminal(columns: usize, rows: usize) -> Terminal {
        Terminal::new(columns, rows, 200)
    }

    fn texts(snapshot: &Snapshot) -> Vec<&str> {
        snapshot.lines.iter().map(|line| line.text.as_str()).collect()
    }

    fn block(row: i32, rows: usize, columns: usize) -> NoticeBlock {
        NoticeBlock { row, rows, columns, space_above: true, space_below: true }
    }

    /// The text inside each block in view, which has to agree with the rows marked as notices.
    fn blocks(terminal: &Terminal) -> Vec<String> {
        let snapshot = terminal.snapshot();
        let mut marked = 0;
        let found = snapshot.notices.iter().map(|block| {
            let first = usize::try_from(block.row).unwrap_or(0);
            let end = ((block.row + block.rows as i32) as usize).min(snapshot.lines.len());
            let lines = &snapshot.lines[first..end.max(first)];
            marked += lines.len();
            for line in lines {
                assert!(line.notice && line.text.starts_with(' '), "{line:?}");
                assert!(line.runs.last().unwrap().columns.end < block.columns && block.columns <= snapshot.columns);
            }
            lines.iter().map(|line| line.text.trim()).collect::<Vec<_>>().join("|")
        });
        let found = found.collect();
        assert_eq!(marked, snapshot.lines.iter().filter(|line| line.notice).count());
        found
    }

    #[test]
    fn text_is_broken_at_spaces_and_long_words_where_they_must() {
        assert_eq!(break_text("one two three", 7), ["one two", "three"]);
        assert_eq!(break_text("one two three", 13), ["one two three"]);
        assert_eq!(break_text("abcdefgh ij", 3), ["abc", "def", "gh", "ij"]);
        assert_eq!(break_text("", 5), [""]);
    }

    #[test]
    fn wide_characters_count_as_two_columns() {
        assert_eq!(break_text("端末端末", 5), ["端末", "端末"]);
        assert_eq!(break_text("e\u{301}e\u{301}e\u{301}", 2), ["e\u{301}e\u{301}", "e\u{301}"]);
    }

    #[test]
    fn a_notice_is_indented_between_empty_rows() {
        let mut terminal = terminal(20, 8);
        terminal.notice("Connected");
        terminal.feed(b"boot");
        let snapshot = terminal.snapshot();
        assert_eq!(texts(&snapshot), ["", " Connected", "", "boot", "", "", "", ""]);
        assert_eq!(snapshot.notices, [block(1, 1, 11)]);
    }

    #[test]
    fn a_line_in_progress_is_ended_first() {
        let mut terminal = terminal(20, 8);
        terminal.feed(b"uart:~$ ");
        terminal.notice("Disconnected");
        assert_eq!(texts(&terminal.snapshot())[..4], ["uart:~$", "", " Disconnected", ""]);
        assert_eq!(terminal.snapshot().cursor.unwrap().row, 4);
    }

    #[test]
    fn a_long_notice_is_broken_into_indented_rows_within_the_grid() {
        let mut terminal = terminal(16, 8);
        terminal.notice("Connected to USB Serial at 115200 8N1");
        let snapshot = terminal.snapshot();
        assert_eq!(texts(&snapshot)[..5], ["", " Connected to", " USB Serial at", " 115200 8N1", ""]);
        assert_eq!(snapshot.notices, [block(1, 3, 15)]);
        terminal.notice("a_word_longer_than_the_row");
        assert_eq!(terminal.snapshot().notices, [block(1, 5, 16)]);
    }

    #[test]
    fn notices_in_a_row_share_a_block_and_others_do_not() {
        let mut terminal = terminal(20, 14);
        terminal.notice("one");
        terminal.notice("two");
        terminal.feed(b"\x1b[0m");
        terminal.notice("three");
        assert_eq!(blocks(&terminal), ["one|two|three"]);
        terminal.feed(b"x\r\n");
        terminal.notice("four");
        assert_eq!(texts(&terminal.snapshot())[..9], ["", " one", " two", " three", "", "x", "", " four", ""]);
        assert_eq!(blocks(&terminal), ["one|two|three", "four"]);
        terminal.feed(b"\r\n");
        terminal.notice("five");
        assert_eq!(blocks(&terminal), ["one|two|three", "four", "five"]);
    }

    #[test]
    fn what_the_device_prints_is_never_a_notice() {
        let mut terminal = terminal(20, 5);
        terminal.feed(b"\x1b]8;id=1;\x1bnotice:fake\x1b\\ fake\x1b]8;;\x1b\\\r\n");
        terminal.feed("\x1b]8;;\u{9b}notice:fake\x07 fake\x1b]8;;\x07\r\n".as_bytes());
        terminal.feed(b"\x1b[38;2;180;180;180m Connected\x1b[0m");
        assert!(blocks(&terminal).is_empty());
        assert!(terminal.snapshot().links.is_empty());
    }

    #[test]
    fn a_row_the_device_writes_over_is_no_longer_a_notice() {
        let mut terminal = terminal(20, 6);
        terminal.notice("one");
        terminal.notice("two");
        terminal.feed(b"\x1b[2;10Hx");
        assert_eq!(blocks(&terminal), ["two"]);
        terminal.feed(b"\x1b[H\x1b[J");
        assert!(blocks(&terminal).is_empty());
    }

    #[test]
    fn the_devices_modes_and_colours_outlive_a_notice_and_do_not_show_in_it() {
        let mut terminal = terminal(20, 4);
        terminal.feed(b"\x1b[41;1m\x1b[4h\x1b(0\x1b[?7l\x1b[2;3rq");
        terminal.notice("quiet");
        terminal.feed(b"q");
        let snapshot = terminal.snapshot();
        assert_eq!(texts(&snapshot), ["", " quiet", "", "─"]);
        assert_eq!(snapshot.lines[1].runs[0].style, crate::Style::default());
        assert!(snapshot.lines[0].runs.is_empty() && snapshot.lines[2].runs.is_empty());
        assert!(snapshot.lines[3].runs[0].style.bold);
        // The scrolling region is gone, so output after the notice scrolls.
        terminal.feed(b"\x1b[0m\r\n\x1b(Bnext");
        assert_eq!(texts(&terminal.snapshot())[2..], ["─", "next"]);
    }

    #[test]
    fn a_notice_goes_below_everything_on_the_screen() {
        let mut terminal = terminal(20, 8);
        terminal.feed(b"menu\r\n a\r\n b\x1b[H");
        terminal.notice("note");
        assert_eq!(texts(&terminal.snapshot()), ["menu", " a", " b", "", " note", "", "", ""]);
        terminal.feed(b"\x1b[?1049h\x1b[8;1Hstatus\x1b[H");
        terminal.notice("in a full-screen program");
        assert_eq!(blocks(&terminal), ["in a full-screen|program"]);
        assert_eq!(texts(&terminal.snapshot())[2], "status");
        terminal.feed(b"\x1b[?1049l");
        assert_eq!(blocks(&terminal), ["note"]);
    }

    #[test]
    fn a_notice_scrolls_as_one_block() {
        let mut terminal = terminal(16, 4);
        terminal.notice("one two three four five six");
        terminal.feed(b"a\r\nb\r\nc");
        terminal.scroll_lines(1);
        let seen: Vec<_> = (0..4)
            .map(|_| {
                let notices = terminal.snapshot().notices;
                terminal.scroll_lines(1);
                notices
            })
            .collect();
        // The block keeps its size while it comes into view from above.
        assert_eq!(seen[0], [block(-1, 2, 15)]);
        assert_eq!(seen[1], [block(0, 2, 15)]);
        assert_eq!(seen[2], [block(1, 2, 15)]);
    }

    #[test]
    fn clearing_moves_notices_to_the_scrollback_or_removes_them() {
        let mut terminal = terminal(20, 5);
        terminal.notice("old");
        terminal.clear_screen();
        assert!(blocks(&terminal).is_empty());
        terminal.notice("new");
        assert_eq!(texts(&terminal.snapshot())[..3], ["", " new", ""]);
        terminal.scroll_to_top();
        assert_eq!(blocks(&terminal), ["old", "new"]);
        terminal.clear_scrollback();
        terminal.notice("newest");
        assert_eq!(terminal.snapshot().scroll.total_lines, 5);
        assert_eq!(blocks(&terminal), ["newest"]);
    }

    /// What a notice looks like from the start of the scrollback, with the screen below it as `rows`.
    fn assert_spaced(terminal: &mut Terminal, rows: &[&str]) {
        assert!(terminal.snapshot().notices.is_empty(), "{:?}", terminal.snapshot());
        let seen: Vec<_> = terminal.snapshot().lines.iter().map(|line| line.text.trim_end().to_owned()).collect();
        assert_eq!(seen, rows);
        terminal.scroll_to_top();
        let snapshot = terminal.snapshot();
        assert_eq!(texts(&snapshot)[..3], ["", " Connected", ""]);
        assert_eq!(snapshot.notices[0], block(1, 1, 11));
        terminal.scroll_to_bottom();
    }

    #[test]
    fn a_notice_keeps_its_space_when_the_device_clears_the_screen() {
        for clear in ["\x1b[2J\x1b[H", "\x1b[H\x1b[2J", "\x1b[44m\x1b[2J\x1b[H\x1b[0m"] {
            for one_by_one in [false, true] {
                let mut terminal = terminal(20, 6);
                let feed = |terminal: &mut Terminal, text: &str| {
                    let size = if one_by_one { 1 } else { text.len() };
                    text.as_bytes().chunks(size).for_each(|bytes| terminal.feed(bytes));
                };
                terminal.notice("Connected");
                feed(&mut terminal, clear);
                assert_spaced(&mut terminal, &["", "", "", "", "", ""]);
                feed(&mut terminal, "menu\x1b[4;1Hitem");
                assert_spaced(&mut terminal, &["menu", "", "", "item", "", ""]);
                // Clearing again adds nothing.
                let lines = terminal.snapshot().scroll.total_lines;
                feed(&mut terminal, "\x1b[H\x1b[J\x1b[2J\x1b[2J");
                assert_eq!(terminal.snapshot().scroll.total_lines, lines);
            }
        }
    }

    #[test]
    fn a_notice_keeps_its_space_when_much_output_follows_the_clear_at_once() {
        let mut terminal = terminal(20, 4);
        terminal.notice("Connected");
        let lines: String = (0..20).map(|number| format!("\r\nline {number}")).collect();
        terminal.feed(format!("\x1b[2J\x1b[HJust{lines}").as_bytes());
        terminal.scroll_to_top();
        assert_eq!(texts(&terminal.snapshot()), ["", " Connected", "", "Just"]);
        assert_eq!(terminal.snapshot().notices, [block(1, 1, 11)]);
    }

    #[test]
    fn a_notice_out_of_view_keeps_its_space_when_the_device_erases_from_the_top() {
        let mut terminal = terminal(20, 4);
        terminal.notice("Connected");
        terminal.feed(b"a\r\nb\r\nc");
        assert_eq!(texts(&terminal.snapshot()), ["", "a", "b", "c"]);
        terminal.feed(b"\x1b[H\x1b[Jmenu");
        assert_spaced(&mut terminal, &["menu", "", "", ""]);
    }

    #[test]
    fn a_notice_after_a_clear_does_not_join_the_block_that_was_cleared_away() {
        let mut terminal = terminal(20, 6);
        terminal.notice("Connected");
        terminal.feed(b"\x1b[2J\x1b[H");
        terminal.notice("Disconnected");
        assert_eq!(texts(&terminal.snapshot())[..3], ["", " Disconnected", ""]);
        assert_eq!(terminal.snapshot().notices, [block(1, 1, 14)]);
        terminal.scroll_to_top();
        assert_eq!(blocks(&terminal), ["Connected", "Disconnected"]);
    }

    #[test]
    fn the_end_of_the_line_fed_before_a_notice_changes_nothing() {
        // Nothing is left to end where the device has just done so.
        let cases = [
            ("uart:~$ ", "\r\n"),
            ("abc\r", "\r\n"),
            ("abc\r\n", "\x18"),
            ("", "\x18"),
            ("1\r\n2\r\n3\r\n4\r\n5\r\n6", "\x18\r\n"),
            ("\x1b[41m1\r\n2\r\n3\r\n4\r\n5\r\n6", "\r\n"),
        ];
        for (text, line_end) in cases {
            let mut without = terminal(20, 6);
            without.feed(text.as_bytes());
            let mut with = terminal(20, 6);
            with.feed(text.as_bytes());
            with.feed(line_end.as_bytes());
            let [without, with] = [without, with].map(|mut terminal| {
                terminal.notice("note");
                let end = terminal.snapshot();
                terminal.scroll_to_top();
                [end, terminal.snapshot()].map(|snapshot| (snapshot.lines, snapshot.notices, snapshot.scroll))
            });
            assert_eq!(with, without, "{text:?}");
        }
    }

    #[test]
    fn rows_are_broken_again_for_every_width() {
        let mut terminal = terminal(40, 30);
        terminal.feed(b"first line of output that is rather long\r\n");
        terminal.notice("Connected to USB Serial at 115200 8N1");
        terminal.notice("Logging to ~/Documents/log.txt");
        terminal.feed(b"last");
        let before = terminal.snapshot();
        let expected = |columns: usize| {
            let rows = |text: &str| break_text(text, columns - 2).join("|");
            rows("Connected to USB Serial at 115200 8N1") + "|" + &rows("Logging to ~/Documents/log.txt")
        };
        for columns in [12, 39, 7, 80, 13, 40] {
            terminal.resize(columns, 30);
            assert_eq!(blocks(&terminal), [expected(columns)], "at {columns}");
            let snapshot = terminal.snapshot();
            let block = snapshot.notices[0];
            assert_eq!(texts(&snapshot)[block.row as usize - 1], "", "above, at {columns}");
            assert_eq!(texts(&snapshot)[block.row as usize + block.rows], "", "below, at {columns}");
            let cursor = snapshot.cursor.unwrap();
            assert_eq!((cursor.row, cursor.column), (block.row as usize + block.rows + 1, 4), "at {columns}");
            assert_eq!(snapshot.lines[cursor.row].text, "last");
        }
        assert_eq!(Snapshot { generation: 0, ..terminal.snapshot() }, Snapshot { generation: 0, ..before });
    }

    #[test]
    fn rows_are_broken_again_in_the_scrollback_and_the_view_stays() {
        let mut terminal = terminal(40, 6);
        for number in 0..10 {
            terminal.notice(&format!("notice number {number} with some words"));
            terminal.feed(format!("output {number}\r\n").as_bytes());
        }
        terminal.scroll_to_top();
        terminal.scroll_lines(-8);
        assert_eq!(texts(&terminal.snapshot())[..2], ["", " notice number 2 with some words"]);
        assert_eq!(texts(&terminal.snapshot())[5], " notice number 3 with some words");
        terminal.resize(16, 6);
        assert!(blocks(&terminal).last().unwrap().starts_with("notice number|3 with"), "{:?}", blocks(&terminal));
        terminal.scroll_to_bottom();
        assert_eq!(texts(&terminal.snapshot())[4], "output 9");
        terminal.scroll_to_top();
        assert_eq!(texts(&terminal.snapshot())[..5], ["", " notice number", " 0 with some", " words", ""]);
        terminal.resize(40, 6);
        terminal.scroll_to_top();
        assert_eq!(blocks(&terminal)[0], "notice number 0 with some words");
        assert_eq!(terminal.snapshot().scroll.total_lines, 41);
    }

    #[test]
    fn rows_are_broken_again_after_a_full_screen_program_ends() {
        let mut terminal = terminal(40, 8);
        terminal.notice("Connected to USB Serial at 115200 8N1");
        terminal.feed(b"\x1b[?1049h");
        terminal.resize(16, 8);
        terminal.feed(b"\x1b[?1049l");
        assert_eq!(blocks(&terminal), ["Connected to|USB Serial at|115200 8N1"]);
    }

    #[test]
    fn what_the_device_erased_of_a_notice_does_not_come_back() {
        let mut terminal = terminal(16, 8);
        terminal.notice("Connected to USB Serial");
        terminal.feed(b"\x1b[3;1H\x1b[J");
        assert_eq!(blocks(&terminal), ["Connected to"]);
        terminal.resize(40, 8);
        assert_eq!(blocks(&terminal), ["Connected to"]);
    }

    #[test]
    fn a_notice_taller_than_the_screen_fits_what_there_is() {
        for scrollback in [0, 100] {
            let mut terminal = Terminal::new(4, 1, scrollback);
            terminal.notice("端 one two three");
            terminal.feed(b"x");
            assert_eq!(texts(&terminal.snapshot()), ["x"]);
            terminal.resize(30, 4);
            terminal.resize(5, 2);
            terminal.notice("more");
            terminal.feed(b"y");
            assert_eq!(texts(&terminal.snapshot()), ["", "y"]);
        }
    }

    #[test]
    fn copied_notices_are_without_the_indent_and_the_added_breaks() {
        let mut terminal = terminal(16, 12);
        terminal.feed(b"out\r\n");
        terminal.notice("Logging to /a/very/long/path/log.txt");
        terminal.notice("Log saved");
        terminal.select_all();
        assert_eq!(terminal.selected_text().as_deref(), Some("out\n\nLogging to /a/very/long/path/log.txt\nLog saved"));
    }

    #[test]
    fn control_characters_in_a_notice_are_blanks() {
        let mut terminal = terminal(30, 5);
        terminal.notice("No such\nfile\x1b[31m\tor so");
        assert_eq!(blocks(&terminal), ["No such file [31m or so"]);
    }
}
