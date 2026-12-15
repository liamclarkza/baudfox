//! What is on screen, in the form a painter wants it.

use std::ops::Range;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{self, NamedColor};

use crate::links;
use crate::notice;
use crate::style::{CursorShape, Rgb, Style};
use crate::terminal::Terminal;
use crate::text::{self, Grid};

/// Combining characters drawn over one cell. A device can send any number of them.
const MAX_COMBINING: usize = 8;

/// How far above and below the view a notice block is followed to find its ends.
const MAX_BLOCK_OVERHANG: i32 = 500;

/// The visible part of a terminal. Rows and columns count from 0 at the top left of the view.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// The terminal's [`generation`](Terminal::generation) this was made at.
    pub generation: u64,
    pub columns: usize,
    /// One for each visible row, from the top.
    pub lines: Vec<Line>,
    /// `None` when the device has hidden it or it is scrolled out of view.
    pub cursor: Option<Cursor>,
    pub notices: Vec<NoticeBlock>,
    pub links: Vec<Link>,
    pub scroll: ScrollPosition,
    /// The terminal's own colours, where the device has replaced them.
    pub device_colors: DeviceColors,
}

impl Snapshot {
    /// The link at a cell, to open it or to show that it can be.
    pub fn link_at(&self, row: usize, column: usize) -> Option<&Link> {
        self.links.iter().find(|link| link.covers(row, column))
    }
}

/// A row of the screen.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Line {
    /// The text of all runs, one after the other. The row is empty to the right of the last run.
    pub text: String,
    /// In order of their columns and without overlap.
    pub runs: Vec<Run>,
    pub selection: Option<Range<usize>>,
    /// Columns of search matches, the current one included.
    pub matches: Vec<Range<usize>>,
    pub current_match: Option<Range<usize>>,
    /// The row is part of a notice, whose text has a colour of its own.
    pub notice: bool,
}

/// Cells next to each other that look the same.
#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub columns: Range<usize>,
    /// Where its text is in the line's, in bytes.
    pub text: Range<usize>,
    /// Columns each character takes up, 1 or 2. Each character has its place on the grid: the character at
    /// index `i` starts at column `columns.start + i * cell_width`.
    pub cell_width: usize,
    /// The run is a single cell whose character has combining characters after it.
    pub combined: bool,
    pub style: Style,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub row: usize,
    pub column: usize,
    /// Columns it covers: 2 on a wide character.
    pub width: usize,
    pub shape: CursorShape,
    pub blinking: bool,
}

/// One notice, or several that follow one another, to be drawn as a single rounded block.
///
/// The text starts in column 1 and the block covers columns 0 to `columns`, so there is a cell of padding on
/// either side. It never reaches past the terminal's last column. To match that, let the block reach into the
/// rows above and below, where `space_above` and `space_below` say that they are empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoticeBlock {
    /// The first row with text. Negative when it is above the view: draw the whole block and clip it.
    pub row: i32,
    pub rows: usize,
    /// The width of the block, padding included.
    pub columns: usize,
    pub space_above: bool,
    pub space_below: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Always an http or https address, as the device wrote it.
    pub url: String,
    /// The visible cells it covers.
    pub spans: Vec<LinkSpan>,
}

impl Link {
    pub fn covers(&self, row: usize, column: usize) -> bool {
        self.spans.iter().any(|span| span.row == row && span.columns.contains(&column))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    pub row: usize,
    pub columns: Range<usize>,
}

/// Where the view is, for a scrollbar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrollPosition {
    /// The first visible line, counting from the oldest.
    pub first_line: usize,
    pub visible_lines: usize,
    pub total_lines: usize,
}

impl ScrollPosition {
    /// Lines below the view. 0 when it follows the output.
    pub fn below(&self) -> usize {
        self.total_lines.saturating_sub(self.first_line + self.visible_lines)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DeviceColors {
    pub foreground: Option<Rgb>,
    pub background: Option<Rgb>,
    pub cursor: Option<Rgb>,
}

impl Terminal {
    /// What is visible now. The cost depends on the size of the screen only, some 0.1 ms; still, there is no need
    /// to ask again while [`generation`](Self::generation) stays the same.
    pub fn snapshot(&self) -> Snapshot {
        let grid = self.term.grid();
        let offset = grid.display_offset();
        let first = index::Line(-(offset as i32));
        let last = first + (grid.screen_lines() as i32 - 1);

        let mut lines: Vec<Line> = (first.0..=last.0).map(|line| self.line(index::Line(line))).collect();
        if let Some(selected) = self.selected_rows() {
            for (row, line) in lines.iter_mut().enumerate() {
                line.selection = selected.columns(grid, first + row);
            }
        }
        let found = self.visible_matches(first, last);
        for (number, (start, end)) in found.cells.into_iter().enumerate() {
            for line in start.line.max(first).0..=end.line.min(last).0 {
                let left = if line == start.line.0 { start.column.0 } else { 0 };
                let right = if line == end.line.0 { end.column.0 + 1 } else { grid.columns() };
                let target = &mut lines[(line - first.0) as usize];
                target.matches.push(left..right);
                if found.current == Some(number) {
                    target.current_match = Some(left..right);
                }
            }
        }

        let history = grid.history_size();
        let color = |name: NamedColor| self.term.colors()[name].map(Rgb::from);
        Snapshot {
            generation: self.generation(),
            columns: grid.columns(),
            lines,
            cursor: self.cursor(),
            notices: notice_blocks(grid, first, last),
            links: links::find(grid, first, last),
            scroll: ScrollPosition {
                first_line: history - offset.min(history),
                visible_lines: grid.screen_lines(),
                total_lines: grid.total_lines(),
            },
            device_colors: DeviceColors {
                foreground: color(NamedColor::Foreground),
                background: color(NamedColor::Background),
                cursor: color(NamedColor::Cursor),
            },
        }
    }

    fn line(&self, line: index::Line) -> Line {
        let row = &self.term.grid()[line];
        let mut out = Line { notice: notice::extent(row).is_some(), ..Line::default() };
        let cells = &row[..];
        let end = cells.iter().rposition(shows).map_or(0, |last| last + 1);
        let mut previous: Option<&Cell> = None;
        let mut column = 0;
        while column < end {
            let cell = &cells[column];
            let cell_width = if cell.flags.contains(Flags::WIDE_CHAR) && column + 1 < cells.len() { 2 } else { 1 };
            let combining = text::zero_width(cell);
            let start = out.text.len();
            out.text.push(if cell.c == '\t' { ' ' } else { cell.c });
            out.text.extend(combining.iter().take(MAX_COMBINING));
            let combined = !combining.is_empty();

            let next = column + cell_width;
            match out.runs.last_mut() {
                Some(run)
                    if !combined
                        && !run.combined
                        && run.cell_width == cell_width
                        && previous.is_some_and(|previous| alike(previous, cell)) =>
                {
                    run.columns.end = next;
                    run.text.end = out.text.len();
                }
                _ => out.runs.push(Run {
                    columns: column..next,
                    text: start..out.text.len(),
                    cell_width,
                    combined,
                    style: Style::of(cell, self.term.colors()),
                }),
            }
            previous = Some(cell);
            column = next;
        }
        out
    }

    fn cursor(&self) -> Option<Cursor> {
        let grid = self.term.grid();
        let style = self.term.cursor_style();
        if !self.term.mode().contains(TermMode::SHOW_CURSOR) {
            return None;
        }
        let shape = match style.shape {
            ansi::CursorShape::Block | ansi::CursorShape::HollowBlock => CursorShape::Block,
            ansi::CursorShape::Underline => CursorShape::Underline,
            ansi::CursorShape::Beam => CursorShape::Bar,
            ansi::CursorShape::Hidden => return None,
        };
        let mut point = grid.cursor.point;
        let row = point.line.0 as usize + grid.display_offset();
        if row >= grid.screen_lines() {
            return None;
        }
        if point.column > 0 && grid[point].flags.contains(Flags::WIDE_CHAR_SPACER) {
            point.column -= 1;
        }
        let wide = grid[point].flags.contains(Flags::WIDE_CHAR) && point.column < grid.last_column();
        let width = if wide { 2 } else { 1 };
        Some(Cursor { row, column: point.column.0, width, shape, blinking: style.blinking })
    }
}

/// Whether anything would be drawn for the cell.
fn shows(cell: &Cell) -> bool {
    !matches!(cell.c, ' ' | '\t')
        || cell.bg != ansi::Color::Named(NamedColor::Background)
        || cell.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT | Flags::WIDE_CHAR_SPACER)
        || !text::zero_width(cell).is_empty()
}

fn alike(a: &Cell, b: &Cell) -> bool {
    let layout = Flags::WRAPLINE | Flags::WIDE_CHAR | Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
    a.fg == b.fg
        && a.bg == b.bg
        && a.flags.difference(layout) == b.flags.difference(layout)
        && a.underline_color() == b.underline_color()
}

/// The notice blocks in view. One that has just scrolled out counts as long as the row beside it, which its
/// padding reaches into, is in view.
fn notice_blocks(grid: &Grid, first: index::Line, last: index::Line) -> Vec<NoticeBlock> {
    let inside = |line: index::Line| line >= grid.topmost_line() && line <= grid.bottommost_line();
    let extent = |line: index::Line| inside(line).then(|| notice::extent(&grid[line])).flatten();
    let empty = |line: index::Line| inside(line) && grid[line].is_clear();
    let mut blocks = Vec::new();
    let mut line = first - 1;
    while line <= last + 1 {
        let Some(mut end) = extent(line) else {
            line += 1;
            continue;
        };
        let mut start = line;
        while line < last + MAX_BLOCK_OVERHANG {
            let Some(wider) = extent(line + 1) else { break };
            end = end.max(wider);
            line += 1;
        }
        while start > first - MAX_BLOCK_OVERHANG {
            let Some(wider) = extent(start - 1) else { break };
            end = end.max(wider);
            start -= 1;
        }
        let (space_above, space_below) = (empty(start - 1), empty(line + 1));
        if start <= last && line >= first || start > last && space_above || line < first && space_below {
            blocks.push(NoticeBlock {
                row: (start - first).0,
                rows: (line - start).0 as usize + 1,
                columns: (end + 1).min(grid.columns()),
                space_above,
                space_below,
            });
        }
        line += 1;
    }
    blocks
}
