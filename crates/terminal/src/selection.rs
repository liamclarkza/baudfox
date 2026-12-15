//! Selecting text with the pointer, and reading it out.

use std::ops::Range;

use alacritty_terminal::grid::{BidirectionalIterator, Dimensions};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;

use crate::notice;
use crate::terminal::Terminal;
use crate::text::{self, Grid};

/// Brackets that are selected with what is between them. Not < and >, which are prompts and arrows more often.
const BRACKETS: [(char, char); 3] = [('(', ')'), ('[', ']'), ('{', '}')];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionKind {
    /// From one character to another.
    Simple,
    /// Whole words.
    Word,
    /// Whole lines, over all the rows they take up.
    Line,
    /// A rectangle.
    Block,
}

/// A place on the visible screen, as the pointer gives it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellPosition {
    /// Counted from the top of the view. Negative above it.
    pub row: i32,
    pub column: usize,
    /// On the right half of the cell. A selection takes in the cells of which it covers the middle.
    pub right_half: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UnitKind {
    Word,
    Line,
}

/// The word or line a selection began with, which stays selected however it is extended.
///
/// The emulator holds the selection as the cells it covers and moves them with the content. So the lines here
/// are counted from the selection's last one, and are negative above it.
#[derive(Clone, Copy)]
pub(crate) struct SelectionUnit {
    kind: UnitKind,
    first: Point,
    last: Point,
}

impl Terminal {
    /// Begins a selection, for example where the mouse button goes down. A simple or block selection stays
    /// empty until it is extended. A word selection on a bracket takes everything up to the one it belongs to,
    /// if that is within some 500 rows.
    ///
    /// What a word or a line is, is decided here and in [`extend_selection`](Self::extend_selection). It does not
    /// grow with output that comes later.
    pub fn start_selection(&mut self, kind: SelectionKind, at: CellPosition) {
        let (point, side) = self.locate(at);
        let kind = match kind {
            SelectionKind::Simple => return self.select_from(SelectionType::Simple, point, side),
            SelectionKind::Block => return self.select_from(SelectionType::Block, point, side),
            SelectionKind::Word => UnitKind::Word,
            SelectionKind::Line => UnitKind::Line,
        };
        let bracket = (kind == UnitKind::Word).then(|| matching_bracket(self.term.grid(), point)).flatten();
        let unit = match bracket {
            Some(other) => (point.min(other), point.max(other)),
            None => self.unit_at(kind, point),
        };
        self.select_units(kind, unit, unit);
    }

    fn select_from(&mut self, kind: SelectionType, point: Point, side: Side) {
        self.term.selection = Some(Selection::new(kind, point, side));
        self.selection_unit = None;
        self.touch();
    }

    /// Selects from the first cell of `all` to its last. `origin` is the part that the selection began with.
    fn select_units(&mut self, kind: UnitKind, origin: (Point, Point), all: (Point, Point)) {
        let mut selection = Selection::new(SelectionType::Simple, all.0, Side::Left);
        selection.update(all.1, Side::Right);
        self.term.selection = Some(selection);
        let from_last = |point: Point| Point::new(point.line - all.1.line.0, point.column);
        self.selection_unit = Some(SelectionUnit { kind, first: from_last(origin.0), last: from_last(origin.1) });
        self.touch();
    }

    /// The first and the last cell of the word or line at a point.
    fn unit_at(&self, kind: UnitKind, point: Point) -> (Point, Point) {
        match kind {
            UnitKind::Word => word_at(self.term.grid(), point, self.term.semantic_escape_chars()),
            UnitKind::Line => (self.term.line_search_left(point), self.term.line_search_right(point)),
        }
    }

    /// Where the word or line that the selection began with is now, as far as it is still there.
    fn selection_origin(&self, unit: SelectionUnit) -> (Point, Point) {
        let top = Point::new(self.term.grid().topmost_line(), Column(0));
        let range = self.term.selection.as_ref().and_then(|selection| selection.to_range(&self.term));
        let Some(range) = range else { return (top, top) };
        let place = |point: Point| Point::new(range.end.line + point.line.0, point.column).max(top);
        (place(unit.first), place(unit.last))
    }

    /// Moves the end of the selection. A row above or below the screen scrolls by as many lines as it is away:
    /// repeat the call on a timer while the pointer is held there.
    pub fn extend_selection(&mut self, to: CellPosition) {
        if self.term.selection.is_none() {
            return;
        }
        let last = self.rows() as i32 - 1;
        self.scroll_lines(to.row.saturating_neg().max(0) - to.row.saturating_sub(last).max(0));
        let (point, side) = self.locate(to);
        if let Some(unit) = self.selection_unit {
            let origin = self.selection_origin(unit);
            let inside = origin.0 <= point && point <= origin.1;
            let here = if inside { origin } else { self.unit_at(unit.kind, point) };
            self.select_units(unit.kind, origin, (origin.0.min(here.0), origin.1.max(here.1)));
        } else if let Some(selection) = &mut self.term.selection {
            selection.update(point, side);
            self.touch();
        }
    }

    /// Selects the scrollback and the screen.
    pub fn select_all(&mut self) {
        let grid = self.term.grid();
        let mut selection =
            Selection::new(SelectionType::Simple, Point::new(grid.topmost_line(), Column(0)), Side::Left);
        selection.update(Point::new(grid.bottommost_line(), grid.last_column()), Side::Right);
        self.term.selection = Some(selection);
        self.selection_unit = None;
        self.touch();
    }

    pub fn clear_selection(&mut self) {
        if self.term.selection.take().is_some() {
            self.touch();
        }
    }

    /// Whether anything is selected, so that it can be copied.
    pub fn has_selection(&self) -> bool {
        self.selected_rows().is_some()
    }

    /// The selected text. Lines that were wrapped are whole again, blanks at their ends are left out, and there
    /// is no line break after the last one. `None` when nothing is selected. Takes time in proportion to the
    /// selection, about 25 ms for 100,000 lines.
    pub fn selected_text(&self) -> Option<String> {
        let selected = self.selected_rows()?;
        let grid = self.term.grid();
        let mut out = String::new();
        for line in (selected.first.0..=selected.last.0).map(Line) {
            let columns = selected.columns(grid, line).unwrap_or_default();
            let row_start = out.len();
            let complete = columns.end >= grid.columns();
            push_row(grid, line, columns, &mut out);
            let row = &grid[line];
            let wrapped = text::wraps(row) && complete && !selected.block;
            if !wrapped {
                let kept = out[row_start..].trim_end_matches(' ').len();
                out.truncate(row_start + kept);
            }
            if line < selected.last && !wrapped {
                out.push_str(notice::joint(row, &grid[line + 1]).filter(|_| !selected.block).unwrap_or("\n"));
            }
        }
        out.truncate(out.trim_end_matches('\n').len());
        Some(out)
    }

    /// The point of the grid that the pointer is at, within the visible rows.
    fn locate(&self, at: CellPosition) -> (Point, Side) {
        let grid = self.term.grid();
        let row = at.row.clamp(0, grid.screen_lines() as i32 - 1);
        let line = Line(row) - grid.display_offset();
        let side = if at.right_half || at.column >= grid.columns() { Side::Right } else { Side::Left };
        (Point::new(line, Column(at.column).min(grid.last_column())), side)
    }

    pub(crate) fn selected_rows(&self) -> Option<SelectedRows> {
        let selection = self.term.selection.as_ref().filter(|selection| !selection.is_empty())?;
        let range = selection.to_range(&self.term)?;
        Some(SelectedRows {
            first: range.start.line,
            last: range.end.line,
            start: range.start.column.0,
            end: range.end.column.0 + 1,
            block: range.is_block,
        })
    }
}

/// The first and the last cell of the word at a point, which may go on over the ends of rows. It is cut off
/// where it is longer than any word, so that output without a blank in it does not take long to go through.
fn word_at(grid: &Grid, at: Point, separators: &str) -> (Point, Point) {
    let spacer = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
    let ends_line = |point: Point| point.column == grid.last_column() && !text::wraps(&grid[point.line]);
    let near = |point: Point| (point.line.0 - at.line.0).abs() < text::MAX_WRAPPED_ROWS;

    let mut first = at;
    let mut cells = grid.iter_from(at);
    while let Some(cell) = cells.prev() {
        if ends_line(cell.point) || !near(cell.point) {
            break;
        }
        if !cell.flags.intersects(spacer) {
            if separators.contains(cell.c) {
                break;
            }
            first = cell.point;
        }
    }
    let mut last = at;
    for cell in grid.iter_from(at) {
        let separates = !cell.flags.intersects(spacer) && separators.contains(cell.c);
        if ends_line(last) || !near(cell.point) || separates {
            break;
        }
        last = cell.point;
    }
    (first, last)
}

/// The bracket that belongs to the one at a point. Only so many rows are searched, as it may not have one.
fn matching_bracket(grid: &Grid, at: Point) -> Option<Point> {
    let this = grid[at].c;
    let (other, forward) = BRACKETS.iter().find_map(|&(open, close)| match this {
        _ if this == open => Some((close, true)),
        _ if this == close => Some((open, false)),
        _ => None,
    })?;
    let mut cells = grid.iter_from(at);
    let mut inside = 0;
    loop {
        let cell = if forward { cells.next() } else { cells.prev() }?;
        if (cell.point.line.0 - at.line.0).abs() >= text::MAX_WRAPPED_ROWS {
            return None;
        }
        if cell.c == this {
            inside += 1;
        } else if cell.c == other {
            if inside == 0 {
                return Some(cell.point);
            }
            inside -= 1;
        }
    }
}

/// The selection as rows of the grid.
pub(crate) struct SelectedRows {
    first: Line,
    last: Line,
    /// The first column on the first row, or on every row of a block.
    start: usize,
    /// The end column on the last row, or on every row of a block.
    end: usize,
    block: bool,
}

impl SelectedRows {
    /// The columns selected on a row, with both halves of the wide characters at the ends.
    pub fn columns(&self, grid: &Grid, line: Line) -> Option<Range<usize>> {
        if !(self.first..=self.last).contains(&line) {
            return None;
        }
        let row = &grid[line];
        let mut start = if self.block || line == self.first { self.start } else { 0 };
        let mut end = if self.block || line == self.last { self.end } else { row.len() };
        end = end.min(row.len());
        if start > 0 && start < end && row[Column(start)].flags.contains(Flags::WIDE_CHAR_SPACER) {
            start -= 1;
        }
        if end > start && end < row.len() && row[Column(end - 1)].flags.contains(Flags::WIDE_CHAR) {
            end += 1;
        }
        (start < end).then_some(start..end)
    }
}

/// Adds the text in some columns of a row.
fn push_row(grid: &Grid, line: Line, columns: Range<usize>, out: &mut String) {
    let row = &grid[line];
    // The cell that indents a notice is not part of what it says.
    let start = if notice::extent(row).is_some() { columns.start.max(1) } else { columns.start };
    let end = columns.end.min(text::text_length(row));
    let mut after_tab = false;
    for column in start..end {
        let cell = &row[Column(column)];
        if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        // A tab is followed by blank cells up to the next stop.
        after_tab &= cell.c == ' ' && column % 8 != 0;
        if after_tab {
            continue;
        }
        after_tab = cell.c == '\t';
        out.push(cell.c);
        out.extend(text::zero_width(cell));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(row: i32, column: usize) -> CellPosition {
        CellPosition { row, column, right_half: false }
    }

    fn select(terminal: &mut Terminal, kind: SelectionKind, from: (i32, usize), to: (i32, usize)) -> Option<String> {
        terminal.start_selection(kind, at(from.0, from.1));
        terminal.extend_selection(at(to.0, to.1));
        terminal.selected_text()
    }

    fn filled(text: &str) -> Terminal {
        let mut terminal = Terminal::new(10, 5, 100);
        terminal.feed(text.as_bytes());
        terminal
    }

    #[test]
    fn a_simple_selection_covers_the_cells_between_two_places() {
        let mut terminal = filled("hello you\r\nthere");
        assert_eq!(select(&mut terminal, SelectionKind::Simple, (0, 6), (1, 3)).as_deref(), Some("you\nthe"));
        assert_eq!(select(&mut terminal, SelectionKind::Simple, (1, 3), (0, 6)).as_deref(), Some("you\nthe"));
        assert_eq!(select(&mut terminal, SelectionKind::Simple, (0, 3), (0, 3)), None);
        assert!(!terminal.has_selection());
    }

    #[test]
    fn wrapped_lines_are_joined_and_blank_ends_left_out() {
        let mut terminal = filled("0123456789abc   \r\n\r\nx");
        terminal.select_all();
        assert_eq!(terminal.selected_text().as_deref(), Some("0123456789abc\n\nx"));
    }

    #[test]
    fn words_and_lines_go_over_the_end_of_a_row() {
        let mut terminal = filled("one 23456789abc two");
        let word = select(&mut terminal, SelectionKind::Word, (0, 6), (0, 6));
        assert_eq!(word.as_deref(), Some("23456789abc"));
        let line = select(&mut terminal, SelectionKind::Line, (1, 1), (1, 1));
        assert_eq!(line.as_deref(), Some("one 23456789abc two"));
    }

    #[test]
    fn a_word_selection_grows_by_whole_words_around_the_first() {
        let mut terminal = Terminal::new(30, 8, 100);
        terminal.feed("one two three\r\nfour 端末x five\r\n".as_bytes());
        assert_eq!(select(&mut terminal, SelectionKind::Word, (0, 5), (0, 9)).as_deref(), Some("two three"));
        terminal.extend_selection(at(0, 1));
        assert_eq!(terminal.selected_text().as_deref(), Some("one two"));
        terminal.extend_selection(at(1, 6));
        assert_eq!(terminal.selected_text().as_deref(), Some("two three\nfour 端末x"));
        terminal.extend_selection(at(0, 5));
        assert_eq!(terminal.selected_text().as_deref(), Some("two"));
        let lines = select(&mut terminal, SelectionKind::Line, (1, 3), (0, 3));
        assert_eq!(lines.as_deref(), Some("one two three\nfour 端末x five"));
        terminal.extend_selection(at(1, 0));
        assert_eq!(terminal.selected_text().as_deref(), Some("four 端末x five"));
    }

    #[test]
    fn the_first_word_stays_selected_when_output_arrives_while_the_button_is_down() {
        for backward in [false, true] {
            let mut terminal = filled("zero\r\none two\r\nthree");
            let end = if backward { (0, 1) } else { (2, 1) };
            select(&mut terminal, SelectionKind::Word, (1, 5), end);
            terminal.feed(b"\r\na\r\nb\r\nc\r\nd");
            assert_eq!(terminal.snapshot().lines[0].text, "three");
            terminal.extend_selection(at(2, 0));
            assert_eq!(terminal.selected_text().as_deref(), Some("two\nthree\na\nb"));
            // Even when the word has left the scrollback.
            terminal.feed(&b"\r\nmore".repeat(200));
            terminal.extend_selection(at(4, 0));
            terminal.feed(b"\r\nlast");
            terminal.extend_selection(at(4, 0));
            assert!(terminal.selected_text().is_some_and(|text| text.ends_with("more\nlast")));
        }
    }

    #[test]
    fn a_bracket_is_selected_with_the_one_it_belongs_to() {
        let mut terminal = Terminal::new(30, 8, 2000);
        terminal.feed(b"f(a, (b)) {\r\n  x[1]\r\n}\r\nshell> ls");
        let mut word = |row, column| select(&mut terminal, SelectionKind::Word, (row, column), (row, column));
        assert_eq!(word(0, 1).as_deref(), Some("(a, (b))"));
        assert_eq!(word(0, 8).as_deref(), Some("(a, (b))"));
        assert_eq!(word(2, 0).as_deref(), Some("{\n  x[1]\n}"));
        assert_eq!(word(3, 5).as_deref(), Some("shell>"));
        // Not when it is out of reach.
        terminal.feed(&b"\r\n".repeat(1000));
        terminal.feed(b"}");
        assert_eq!(select(&mut terminal, SelectionKind::Word, (7, 0), (7, 0)).as_deref(), Some("}"));
    }

    #[test]
    fn a_word_without_end_is_cut_off() {
        let mut terminal = Terminal::new(10, 5, 5000);
        terminal.feed(&b"U".repeat(30_000));
        let word = select(&mut terminal, SelectionKind::Word, (0, 3), (0, 3)).unwrap();
        assert_eq!(word.len(), 10 * (text::MAX_WRAPPED_ROWS as usize + 4));
    }

    #[test]
    fn a_word_that_is_selected_does_not_grow_with_later_output() {
        let mut terminal = filled("ab");
        select(&mut terminal, SelectionKind::Word, (0, 0), (0, 0));
        terminal.feed(b"cd");
        assert_eq!(terminal.selected_text().as_deref(), Some("ab"));
    }

    #[test]
    fn a_block_takes_the_same_columns_of_each_row() {
        let mut terminal = filled("abcdef\r\nghi\r\nmnopqr");
        assert_eq!(select(&mut terminal, SelectionKind::Block, (0, 2), (2, 4)).as_deref(), Some("cd\ni\nop"));
    }

    #[test]
    fn wide_characters_are_taken_whole() {
        let mut terminal = filled("a端末b");
        assert_eq!(select(&mut terminal, SelectionKind::Simple, (0, 2), (0, 4)).as_deref(), Some("端末"));
        assert_eq!(terminal.snapshot().lines[0].selection, Some(1..5));
        // The last column is too narrow for the character, which goes to the next row.
        let mut terminal = filled("012345678端");
        terminal.select_all();
        assert_eq!(terminal.selected_text().as_deref(), Some("012345678端"));
        assert_eq!(select(&mut terminal, SelectionKind::Simple, (0, 7), (0, 10)).as_deref(), Some("78"));
    }

    #[test]
    fn tabs_are_copied_as_tabs() {
        let mut terminal = Terminal::new(40, 3, 10);
        terminal.feed(b"a\tb\t\tc");
        terminal.select_all();
        assert_eq!(terminal.selected_text().as_deref(), Some("a\tb\t\tc"));
    }

    #[test]
    fn the_selection_stays_on_its_text_as_output_scrolls() {
        let mut terminal = filled("first\r\nsecond\r\n");
        select(&mut terminal, SelectionKind::Simple, (1, 0), (1, 6));
        for _ in 0..50 {
            terminal.feed(b"more\r\n");
        }
        assert_eq!(terminal.selected_text().as_deref(), Some("second"));
        for _ in 0..100 {
            terminal.feed(b"more\r\n");
        }
        assert_eq!(terminal.selected_text(), None);
    }

    #[test]
    fn extending_past_the_edge_scrolls() {
        let mut terminal = filled("");
        for number in 0..20 {
            terminal.feed(format!("\r\n{number}").as_bytes());
        }
        terminal.start_selection(SelectionKind::Simple, CellPosition { row: 4, column: 9, right_half: true });
        terminal.extend_selection(at(-2, 0));
        terminal.extend_selection(at(-1, 0));
        assert_eq!(terminal.snapshot().lines[0].text, "12");
        assert_eq!(terminal.selected_text().as_deref(), Some("12\n13\n14\n15\n16\n17\n18\n19"));
        terminal.extend_selection(at(i32::MAX, 0));
        assert_eq!(terminal.snapshot().scroll.below(), 0);
        terminal.extend_selection(at(i32::MIN, 0));
        assert_eq!(terminal.snapshot().scroll.first_line, 0);
    }
}
