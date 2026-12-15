//! What is left to put right after the emulator has broken all lines again for a new width.

use std::mem;

use alacritty_terminal::grid::{Dimensions, Row, Scroll};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::cell::Cell;

use crate::notice::{self, Replacement};
use crate::text::Grid;

/// Breaks the notices into rows for the new width. Rows that were pushed into the scrollback while there was
/// empty space below the cursor come back; `history` is the size the scrollback had before.
///
/// May change the grid's scrollback limit, which has to be set again afterwards.
pub(crate) fn finish(grid: &mut Grid, history: usize) {
    let replacements = notice::misfits(grid);
    let empty_below = (grid.cursor.point.line.0 + 1..grid.screen_lines() as i32)
        .rev()
        .take_while(|&line| grid[Line(line)].is_clear())
        .count();
    if replacements.is_empty() && (empty_below == 0 || grid.history_size() <= history) {
        return;
    }
    rebuild(grid, history, replacements);
}

fn rebuild(grid: &mut Grid, history: usize, replacements: Vec<Replacement>) {
    let (columns, screen) = (grid.columns(), grid.screen_lines());
    let total = grid.total_lines();

    // Places to carry over, as rows counted from the top: the cursors, and the last row in view.
    let top = grid.topmost_line();
    let index = |line: Line| (line - top).0 as usize;
    let offset = grid.display_offset();
    let places = [grid.cursor.point.line, grid.saved_cursor.point.line, grid.bottommost_line() - offset].map(index);

    // Rows enter the grid only by scrolling, so make room for the most that can be needed.
    let added: usize = replacements.iter().map(|it| it.rows.len().saturating_sub(it.count)).sum();
    let template = mem::take(&mut grid.cursor.template);
    grid.update_history(total - screen + added);
    for _ in 0..added {
        grid.scroll_up(&(Line(0)..Line(screen as i32)), 1);
    }
    grid.cursor.template = template;

    let lines = grid.topmost_line().0..=grid.bottommost_line().0;
    let mut old = lines.clone().take(total).map(|line| mem::take(&mut grid[Line(line)]));
    let mut rows: Vec<Row<Cell>> = Vec::with_capacity(total + added);
    let mut moved = places;
    let mut taken = 0;
    for Replacement { first, count, rows: new } in replacements {
        let start = index(first);
        rows.extend(old.by_ref().take(start - taken));
        taken = start + old.by_ref().take(count).count();
        for (place, before) in moved.iter_mut().zip(places) {
            if before >= taken {
                *place = *place + new.len() - count;
            } else if before >= start {
                *place = rows.len() + (before - start).min(new.len() - 1);
            }
        }
        rows.extend(new);
    }
    rows.extend(old);
    let [cursor, saved_cursor, view] = moved;

    while rows.len() > history.saturating_add(screen).max(cursor + 1) && rows.last().is_some_and(Row::is_clear) {
        rows.pop();
    }
    rows.resize_with(rows.len().max(screen), || Row::new(columns));
    let end = rows.len();
    for line in lines.rev() {
        // Rows that are left over stay in the grid's store for later use, so they have to be whole too.
        grid[Line(line)] = rows.pop().unwrap_or_else(|| Row::new(columns));
    }
    grid.update_history(end - screen);

    let line = |place: usize| Line((place as i32 - (end - screen) as i32).clamp(0, screen as i32 - 1));
    grid.cursor.point.line = line(cursor);
    grid.saved_cursor.point.line = line(saved_cursor);
    grid.cursor.point.column = grid.cursor.point.column.min(Column(columns - 1));
    let target = if offset == 0 { 0 } else { (end - 1).saturating_sub(view) };
    grid.scroll_display(Scroll::Delta(target as i32 - grid.display_offset() as i32));
}
