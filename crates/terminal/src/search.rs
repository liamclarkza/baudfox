//! Finding text in the scrollback and on the screen.
//!
//! Rows in the scrollback no longer change, so each is searched once and only the number of matches in it is
//! kept. The screen is searched again whenever the result is wanted. Rows are told by their number counted
//! from the beginning of the output (`Terminal::top`), which stays with them as they scroll.

use std::collections::VecDeque;
use std::fmt;
use std::ops::RangeInclusive;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Line, Point};
use regex::{Regex, RegexBuilder};

use crate::terminal::Terminal;
use crate::text::{self, Grid, Mapped};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    /// The pattern is a regular expression, in the syntax of the `regex` crate.
    pub regex: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SearchStatus {
    /// Matches found so far.
    pub matches: usize,
    /// Which of them is the current one, counting from 1 at the oldest.
    pub current: Option<usize>,
    /// False while part of the scrollback has not been searched yet; see [`Terminal::advance_search`].
    pub complete: bool,
}

/// A pattern that is not a regular expression. Displays as the reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidPattern(String);

impl fmt::Display for InvalidPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InvalidPattern {}

/// A row number and a column.
type Position = (i64, usize);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Match {
    start: Position,
    /// The last cell of the match.
    end: Position,
}

/// A line in the scrollback with matches.
struct Found {
    /// The number of its first row.
    row: i64,
    rows: i64,
    matches: usize,
}

pub(crate) struct Search {
    regex: Regex,
    current: Option<Match>,
    /// Where the previous search's current match was: changing the pattern goes on from there.
    origin: Option<Position>,
    /// The first row that has not been searched; `None` before the first.
    next: Option<i64>,
    /// The lines in the scrollback with matches, from the oldest.
    found: VecDeque<Found>,
    total: usize,
}

impl Search {
    /// Starts over, because rows have changed or been renumbered.
    pub fn forget(&mut self) {
        self.leave();
        self.next = None;
        self.found.clear();
        self.total = 0;
    }

    /// Lets go of the current match, because another screen is shown.
    pub fn leave(&mut self) {
        self.current = None;
        self.origin = None;
    }

    /// Drops what was found in rows that are no longer in the grid.
    pub fn trim(&mut self, grid: &Grid, top: i64) {
        let oldest = top - grid.history_size() as i64;
        while let Some(line) = self.found.pop_front_if(|line| line.row < oldest) {
            self.total -= line.matches;
            let rows = line.row + line.rows - oldest;
            if rows > 0 {
                // The end of the line is still there.
                let first = Line((oldest - top) as i32);
                let matches = self.count(grid, first, first + (rows as i32 - 1), &mut String::new());
                if matches > 0 {
                    self.total += matches;
                    self.found.push_front(Found { row: oldest, rows, matches });
                }
                break;
            }
        }
        if self.current.is_some_and(|current| current.start.0 < oldest) {
            self.current = None;
        }
    }

    fn count(&self, grid: &Grid, first: Line, last: Line, text: &mut String) -> usize {
        text::read(grid, first, last, text);
        self.regex.find_iter(text).filter(|found| !found.is_empty()).count()
    }

    /// Searches up to `budget` more rows of the scrollback. True when none are left.
    fn advance(&mut self, grid: &Grid, top: i64, budget: usize) -> bool {
        let oldest = top - grid.history_size() as i64;
        let mut next = self.next.unwrap_or(oldest).max(oldest);
        if next > top {
            // Rows have come back from the scrollback onto a taller screen, where they can change.
            next = top + i64::from(text::first_row(grid, Line(0)).0);
            while let Some(line) = self.found.pop_back_if(|line| line.row >= next) {
                self.total -= line.matches;
            }
        }
        let end = next.saturating_add(i64::try_from(budget).unwrap_or(i64::MAX));
        let mut text = String::new();
        let complete = loop {
            if next >= top {
                break true;
            }
            if next >= end {
                break false;
            }
            let first = Line((next - top) as i32);
            let last = text::last_row(grid, first);
            if last >= Line(0) {
                // The line goes on on the screen, so it can still change.
                break true;
            }
            let matches = self.count(grid, first, last, &mut text);
            let rows = i64::from((last - first).0) + 1;
            if matches > 0 {
                self.total += matches;
                self.found.push_back(Found { row: next, rows, matches });
            }
            next += rows;
        };
        self.next = Some(next);
        complete
    }

    /// Whether all of the scrollback has been searched, up to a line that goes on on the screen.
    fn is_complete(&self, grid: &Grid, top: i64) -> bool {
        let oldest = top - grid.history_size() as i64;
        self.next.is_some_and(|next| {
            let next = next.max(oldest);
            next >= top || text::last_row(grid, Line((next - top) as i32)) >= Line(0)
        })
    }

    /// The matches in the line that occupies these rows.
    fn matches_in(&self, grid: &Grid, top: i64, rows: RangeInclusive<Line>) -> impl Iterator<Item = Match> {
        let mapped = Mapped::read(grid, *rows.start(), *rows.end());
        let found: Vec<_> = self.regex.find_iter(&mapped.text).map(|found| found.range()).collect();
        let position = move |point: Point| (top + i64::from(point.line.0), point.column.0);
        let matches: Vec<_> = found
            .into_iter()
            .filter_map(|range| mapped.cells(grid, range))
            .map(|(start, end)| Match { start: position(start), end: position(end) })
            .collect();
        matches.into_iter()
    }

    fn matches_in_line(&self, grid: &Grid, top: i64, number: i64) -> impl DoubleEndedIterator<Item = Match> + use<> {
        let first = Line((number - top) as i32);
        let last = text::last_row(grid, first);
        self.matches_in(grid, top, first..=last).collect::<Vec<_>>().into_iter()
    }

    /// The matches in the rows that are searched afresh each time: the screen and what leads into it.
    fn recent(&self, grid: &Grid, top: i64) -> Vec<Match> {
        let oldest = top - grid.history_size() as i64;
        let first = self.next.unwrap_or(top).clamp(oldest, top);
        self.matches_in_rows(grid, top, Line((first - top) as i32), grid.bottommost_line())
    }

    fn matches_in_rows(&self, grid: &Grid, top: i64, first: Line, last: Line) -> Vec<Match> {
        let mut matches = Vec::new();
        let mut line = first;
        while line <= last {
            let end = text::last_row(grid, line);
            matches.extend(self.matches_in(grid, top, line..=end));
            line = end + 1;
        }
        matches
    }

    /// The next match in a direction, going round at the end. `from` itself counts when `inclusive` is set.
    fn find(&self, grid: &Grid, top: i64, forward: bool, from: Position, inclusive: bool) -> Option<Match> {
        let recent = self.recent(grid, top);
        let line = |index: usize| {
            let number = self.found.get(index)?.row;
            Some(self.matches_in_line(grid, top, number))
        };
        // The line `from` can be in is the last that starts at or before it.
        let after = self.found.partition_point(|line| line.row <= from.0);
        if forward {
            let ahead = |found: &Match| found.start > from || inclusive && found.start == from;
            (after.checked_sub(1).and_then(line).and_then(|mut line| line.find(ahead)))
                .or_else(|| line(after)?.find(ahead))
                .or_else(|| recent.iter().copied().find(ahead))
                .or_else(|| line(0)?.next())
                .or_else(|| recent.first().copied())
        } else {
            let behind = |found: &Match| found.start < from || inclusive && found.start == from;
            (recent.iter().copied().rfind(behind))
                .or_else(|| line(after.checked_sub(1)?)?.rfind(behind))
                .or_else(|| line(after.checked_sub(2)?)?.next_back())
                .or_else(|| recent.last().copied())
                .or_else(|| line(self.found.len().checked_sub(1)?)?.next_back())
        }
    }

    /// The place of the current match among all. `None` too when its text has been overwritten since.
    fn ordinal(&self, grid: &Grid, top: i64, recent: &[Match]) -> Option<usize> {
        let current = self.current?;
        if let Some(index) = recent.iter().position(|found| *found == current) {
            return Some(self.total + index + 1);
        }
        let index = self.found.partition_point(|line| line.row <= current.start.0).checked_sub(1)?;
        let within = self.matches_in_line(grid, top, self.found.get(index)?.row).position(|found| found == current)?;
        let before: usize = self.found.iter().take(index).map(|line| line.matches).sum();
        Some(before + within + 1)
    }
}

/// Matches on the visible rows, as their first and last cells, and which one of them is the current.
pub(crate) struct VisibleMatches {
    pub cells: Vec<(Point, Point)>,
    pub current: Option<usize>,
}

impl Terminal {
    /// Searches for text from now on: matches show up in the snapshot. The view does not move until
    /// [`search_next`](Self::search_next) or [`search_previous`](Self::search_previous). An empty pattern
    /// ends the search. When a pattern is not valid, the previous search stays.
    ///
    /// A match can go on over the end of a row, but not over the end of a line.
    pub fn set_search(&mut self, pattern: &str, options: SearchOptions) -> Result<(), InvalidPattern> {
        if pattern.is_empty() {
            self.clear_search();
            return Ok(());
        }
        let expression = if options.regex { pattern.to_owned() } else { regex::escape(pattern) };
        let regex = RegexBuilder::new(&expression)
            .case_insensitive(!options.case_sensitive)
            .build()
            .map_err(|error| InvalidPattern(reason(&error)))?;
        let origin = self.search.take().and_then(|old| old.current.map(|current| current.start).or(old.origin));
        self.search = Some(Search { regex, current: None, origin, next: None, found: VecDeque::new(), total: 0 });
        self.touch();
        Ok(())
    }

    pub fn clear_search(&mut self) {
        if self.search.take().is_some() {
            self.touch();
        }
    }

    /// Searches up to `rows` more rows of the scrollback for the count in [`search_status`](Self::search_status).
    /// True when all of it has been searched. Call it between frames, with some 10,000 rows (about 2 ms), as
    /// long as it returns false; matches in view are found without it.
    pub fn advance_search(&mut self, rows: usize) -> bool {
        let top = self.top;
        let grid = self.term.grid();
        match &mut self.search {
            Some(search) if !self.term.mode().contains(alacritty_terminal::term::TermMode::ALT_SCREEN) => {
                search.advance(grid, top, rows)
            }
            _ => true,
        }
    }

    /// How many matches there are, and which is the current one. `None` when nothing is searched for.
    pub fn search_status(&self) -> Option<SearchStatus> {
        let search = self.search.as_ref()?;
        let (grid, top) = (self.term.grid(), self.top);
        if self.modes().alternate_screen {
            let matches = search.matches_in_rows(grid, top, Line(0), grid.bottommost_line());
            let current = matches.iter().position(|found| Some(*found) == search.current);
            return Some(SearchStatus {
                matches: matches.len(),
                current: current.map(|index| index + 1),
                complete: true,
            });
        }
        let complete = search.is_complete(grid, top);
        // Until the scrollback has been gone through, its last part is not searched at every frame.
        let recent = if complete {
            search.recent(grid, top)
        } else {
            search.matches_in_rows(grid, top, text::first_row(grid, Line(0)), grid.bottommost_line())
        };
        let current = if complete { search.ordinal(grid, top, &recent) } else { None };
        Some(SearchStatus { matches: search.total + recent.len(), current, complete })
    }

    /// Goes to the next match towards newer output, and from the last on to the first. Starts from the top of
    /// the view. False when there is no match.
    ///
    /// Finishes searching the scrollback if that has not been done, which can take 100 ms at its largest.
    pub fn search_next(&mut self) -> bool {
        self.search_step(true)
    }

    /// Goes to the next match towards older output, starting from the bottom of the view; otherwise like
    /// [`search_next`](Self::search_next).
    pub fn search_previous(&mut self) -> bool {
        self.search_step(false)
    }

    fn search_step(&mut self, forward: bool) -> bool {
        self.advance_search(usize::MAX);
        let alternate = self.modes().alternate_screen;
        let (grid, top) = (self.term.grid(), self.top);
        let view = top - grid.display_offset() as i64;
        let rows = grid.screen_lines() as i64;
        let Some(search) = &mut self.search else { return false };

        let (from, inclusive) = match (search.current, search.origin) {
            (Some(current), _) => (current.start, false),
            (None, Some(origin)) => (origin, true),
            (None, None) if forward => ((view, 0), true),
            (None, None) => ((view + rows, 0), false),
        };
        let found = if alternate {
            let matches = search.matches_in_rows(grid, top, Line(0), grid.bottommost_line());
            let ahead = |found: &&Match| found.start > from || inclusive && found.start == from;
            let behind = |found: &&Match| found.start < from || inclusive && found.start == from;
            if forward {
                matches.iter().find(ahead).or(matches.first()).copied()
            } else {
                matches.iter().rfind(behind).or(matches.last()).copied()
            }
        } else {
            search.find(grid, top, forward, from, inclusive)
        };
        search.current = found;
        self.touch();
        let Some(found) = found else { return false };
        if !(view..view + rows).contains(&found.start.0) {
            self.set_offset(usize::try_from(top - found.start.0 + rows / 2).unwrap_or(0));
        }
        true
    }

    pub(crate) fn visible_matches(&self, first: Line, last: Line) -> VisibleMatches {
        let Some(search) = &self.search else { return VisibleMatches { cells: Vec::new(), current: None } };
        let (grid, top) = (self.term.grid(), self.top);
        let matches = search.matches_in_rows(grid, top, text::first_row(grid, first), last);
        let point = |(number, column): Position| {
            Point::new(Line((number - top) as i32), alacritty_terminal::index::Column(column))
        };
        VisibleMatches {
            current: matches.iter().position(|found| Some(*found) == search.current),
            cells: matches.iter().map(|found| (point(found.start), point(found.end))).collect(),
        }
    }
}

/// The last line of the error, which says what is wrong; the lines before it point at the place.
fn reason(error: &regex::Error) -> String {
    let text = error.to_string();
    let last = text.lines().last().unwrap_or_default();
    last.strip_prefix("error: ").unwrap_or(last).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain(terminal: &mut Terminal, pattern: &str) {
        terminal.set_search(pattern, SearchOptions::default()).unwrap();
    }

    fn status(terminal: &Terminal) -> (usize, Option<usize>) {
        let status = terminal.search_status().unwrap();
        assert!(status.complete);
        (status.matches, status.current)
    }

    /// The text of the rows in view that hold the current match.
    fn current(terminal: &Terminal) -> Option<String> {
        let snapshot = terminal.snapshot();
        let line = snapshot.lines.iter().find(|line| line.current_match.is_some())?;
        Some(line.text.clone())
    }

    fn numbered(lines: usize) -> Terminal {
        let mut terminal = Terminal::new(20, 5, 1000);
        for number in 0..lines {
            terminal.feed(format!("line {number}\r\n").as_bytes());
        }
        terminal
    }

    #[test]
    fn steps_through_matches_in_both_directions_and_goes_round() {
        let mut terminal = numbered(100);
        plain(&mut terminal, "LINE 7");
        assert!(terminal.search_previous());
        assert_eq!(status(&terminal), (11, Some(11)));
        assert_eq!(current(&terminal).as_deref(), Some("line 79"));
        assert!(terminal.search_next());
        assert_eq!(current(&terminal).as_deref(), Some("line 7"));
        assert_eq!(status(&terminal), (11, Some(1)));
        assert!(terminal.search_next());
        assert_eq!(current(&terminal).as_deref(), Some("line 70"));
        assert!(terminal.search_previous() && terminal.search_previous());
        assert_eq!(status(&terminal), (11, Some(11)));
    }

    #[test]
    fn options_choose_case_and_regular_expressions() {
        let mut terminal = Terminal::new(40, 5, 100);
        terminal.feed(b"Error 12\r\nerror 3\r\na.c abc\r\n");
        let mut count = |pattern: &str, case_sensitive, regex| {
            terminal.set_search(pattern, SearchOptions { case_sensitive, regex }).unwrap();
            terminal.advance_search(usize::MAX);
            status(&terminal).0
        };
        assert_eq!(count("error", false, false), 2);
        assert_eq!(count("error", true, false), 1);
        assert_eq!(count("a.c", false, false), 1);
        assert_eq!(count("a.c", false, true), 2);
        assert_eq!(count(r"error \d+$", false, true), 2);
        assert_eq!(count("x*", false, true), 0);
    }

    #[test]
    fn a_bad_pattern_says_why_and_leaves_the_search_alone() {
        let mut terminal = numbered(3);
        plain(&mut terminal, "line");
        let error = terminal.set_search("(", SearchOptions { regex: true, case_sensitive: false }).unwrap_err();
        assert_eq!(error.to_string(), "unclosed group");
        terminal.advance_search(usize::MAX);
        assert_eq!(status(&terminal).0, 3);
    }

    #[test]
    fn finds_text_that_was_wrapped_and_wide_characters() {
        let mut terminal = Terminal::new(8, 4, 100);
        terminal.feed("12345needle\r\n端末x\r\n".as_bytes());
        plain(&mut terminal, "needle");
        let matches = |terminal: &Terminal, row: usize| {
            let line = terminal.snapshot().lines.remove(row);
            line.matches.iter().map(|columns| (columns.start, columns.end)).collect::<Vec<_>>()
        };
        assert_eq!((matches(&terminal, 0), matches(&terminal, 1)), (vec![(5, 8)], vec![(0, 3)]));
        plain(&mut terminal, "末");
        assert_eq!(matches(&terminal, 2), [(2, 4)]);
    }

    #[test]
    fn the_current_match_stays_while_output_arrives() {
        let mut terminal = numbered(50);
        plain(&mut terminal, "line 3");
        assert!(terminal.search_previous());
        assert_eq!(current(&terminal).as_deref(), Some("line 39"));
        for number in 0..500 {
            terminal.feed(format!("line 3 more {number}\r\n").as_bytes());
        }
        assert_eq!(current(&terminal).as_deref(), Some("line 39"));
        terminal.advance_search(usize::MAX);
        assert_eq!(status(&terminal), (511, Some(11)));
    }

    #[test]
    fn matches_that_leave_the_scrollback_are_no_longer_counted() {
        let mut terminal = Terminal::new(20, 5, 10);
        terminal.feed(b"needle\r\n");
        plain(&mut terminal, "needle");
        assert!(terminal.search_previous());
        for _ in 0..30 {
            terminal.feed(b"hay\r\n");
            terminal.advance_search(usize::MAX);
        }
        assert_eq!(status(&terminal), (0, None));
        assert!(!terminal.search_next());
    }

    #[test]
    fn the_count_follows_a_change_of_size_and_erased_scrollback() {
        let mut terminal = numbered(60);
        plain(&mut terminal, "line");
        terminal.advance_search(usize::MAX);
        for (columns, rows) in [(20, 30), (20, 3), (5, 8), (33, 12)] {
            terminal.resize(columns, rows);
            terminal.advance_search(usize::MAX);
            assert_eq!(status(&terminal).0, 60, "at {columns}x{rows}");
        }
        terminal.feed(b"\x1b[H\x1b[2J\x1b[3");
        terminal.feed(b"Jline");
        terminal.advance_search(usize::MAX);
        assert_eq!(status(&terminal).0, 1);
    }

    #[test]
    fn the_scrollback_is_searched_in_portions() {
        let mut terminal = numbered(100);
        plain(&mut terminal, "line");
        assert!(!terminal.search_status().unwrap().complete);
        assert!(!terminal.advance_search(10));
        assert_eq!(terminal.search_status().unwrap().matches, 10 + 4);
        assert!(terminal.advance_search(1000));
        assert_eq!(status(&terminal).0, 100);
    }

    #[test]
    fn a_longer_pattern_goes_on_from_the_current_match() {
        let mut terminal = numbered(100);
        plain(&mut terminal, "line 4");
        assert!(terminal.search_previous() && terminal.search_previous());
        assert_eq!(current(&terminal).as_deref(), Some("line 48"));
        plain(&mut terminal, "line 48");
        assert!(terminal.search_previous());
        assert_eq!(current(&terminal).as_deref(), Some("line 48"));
    }

    #[test]
    fn a_full_screen_program_is_searched_by_itself() {
        let mut terminal = numbered(20);
        plain(&mut terminal, "line 1");
        assert!(terminal.search_previous());
        terminal.feed(b"\x1b[?1049h\x1b[Hmenu line 1\r\nline 1");
        assert!(terminal.search_next());
        assert_eq!(status(&terminal), (2, Some(1)));
        terminal.feed(b"\x1b[?1049l");
        terminal.advance_search(usize::MAX);
        assert_eq!(status(&terminal), (11, None));
    }
}
