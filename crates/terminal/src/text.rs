//! Reading text out of the grid. A line that was too long for the screen occupies several rows; it is
//! read as the one line it is.

use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::{Cell, Flags};

pub(crate) type Grid = alacritty_terminal::grid::Grid<Cell>;

/// A line is read in pieces of this many rows, so that a device that never ends its lines does not make
/// every search and every frame go through all of its output.
pub(crate) const MAX_WRAPPED_ROWS: i32 = 512;

/// Whether the row's text goes on in the row below.
pub(crate) fn wraps(row: &Row<Cell>) -> bool {
    row.last().is_some_and(|cell| cell.flags.contains(Flags::WRAPLINE))
}

pub(crate) fn zero_width(cell: &Cell) -> &[char] {
    cell.zerowidth().unwrap_or_default()
}

/// The number of columns up to the end of the row's text.
pub(crate) fn text_length(row: &Row<Cell>) -> usize {
    if wraps(row) {
        return row.len();
    }
    let last = row[..].iter().rposition(|cell| cell.c != ' ' || !zero_width(cell).is_empty());
    last.map_or(0, |last| last + 1)
}

/// The last row of the line whose first row is `first`.
pub(crate) fn last_row(grid: &Grid, first: Line) -> Line {
    let end = grid.bottommost_line().min(first + (MAX_WRAPPED_ROWS - 1));
    let mut line = first;
    while line < end && wraps(&grid[line]) {
        line += 1;
    }
    line
}

/// The first row of the line that `line` is part of.
pub(crate) fn first_row(grid: &Grid, line: Line) -> Line {
    let end = grid.topmost_line().max(line - (MAX_WRAPPED_ROWS - 1));
    let mut line = line;
    while line > end && wraps(&grid[line - 1]) {
        line -= 1;
    }
    line
}

/// Calls `each` with every cell that holds a character, in the rows from `first` to `last`.
fn visit(grid: &Grid, first: Line, last: Line, mut each: impl FnMut(Point, &Cell)) {
    for line in (first.0..=last.0).map(Line) {
        let row = &grid[line];
        for (column, cell) in row[..Column(text_length(row))].iter().enumerate() {
            if !cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                each(Point::new(line, Column(column)), cell);
            }
        }
    }
}

fn push(text: &mut String, cell: &Cell) {
    // The cells after a tab are blanks of their own, so a tab stands for one of them.
    text.push(if cell.c == '\t' { ' ' } else { cell.c });
    text.extend(zero_width(cell));
}

/// Puts the text of the rows from `first` to `last` into `text`.
pub(crate) fn read(grid: &Grid, first: Line, last: Line, text: &mut String) {
    text.clear();
    visit(grid, first, last, |_, cell| push(text, cell));
}

/// The text of some rows, and which cell each part of it came from.
pub(crate) struct Mapped {
    pub text: String,
    cells: Vec<(usize, Point)>,
}

impl Mapped {
    pub fn read(grid: &Grid, first: Line, last: Line) -> Self {
        let mut mapped = Self { text: String::new(), cells: Vec::new() };
        visit(grid, first, last, |point, cell| {
            mapped.cells.push((mapped.text.len(), point));
            push(&mut mapped.text, cell);
        });
        mapped
    }

    /// The first and the last cell of a part of the text, given in bytes. `None` when it is empty.
    pub fn cells(&self, grid: &Grid, bytes: std::ops::Range<usize>) -> Option<(Point, Point)> {
        if bytes.is_empty() {
            return None;
        }
        let first = self.cells.partition_point(|cell| cell.0 <= bytes.start).checked_sub(1)?;
        let last = self.cells.partition_point(|cell| cell.0 < bytes.end).checked_sub(1)?;
        let (start, mut end) = (self.cells.get(first)?.1, self.cells.get(last)?.1);
        if grid[end].flags.contains(Flags::WIDE_CHAR) && end.column < grid.last_column() {
            end.column += 1;
        }
        Some((start, end))
    }
}
