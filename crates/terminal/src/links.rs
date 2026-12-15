//! Web links on the screen: those the device marks as such (OSC 8) and addresses in its text.

use std::sync::LazyLock;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Hyperlink;
use regex::Regex;

use crate::notice;
use crate::snapshot::{Link, LinkSpan};
use crate::text::{self, Grid, Mapped};

/// An address in running text. The host may be an IPv6 address in brackets.
static ADDRESS: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?i)\bhttps?://(?:\[[0-9a-f:.%]+\])?[^\s<>"'`{}|\\^\[\]\p{Cc}]*"#).ok());

/// The links on the rows from `first` to `last`, with rows counted from `first`.
pub(crate) fn find(grid: &Grid, first: Line, last: Line) -> Vec<Link> {
    let mut links = marked(grid, first, last);
    let given = links.len();
    let mut line = text::first_row(grid, first);
    while line <= last {
        let end = text::last_row(grid, line);
        let mapped = Mapped::read(grid, line, end);
        line = end + 1;
        if !mapped.text.contains("://") {
            continue;
        }
        let Some(address) = LazyLock::force(&ADDRESS) else { break };
        for found in address.find_iter(&mapped.text) {
            let url = without_punctuation(found.as_str());
            if !is_web_address(url) {
                continue;
            }
            let Some((start, end)) = mapped.cells(grid, found.start()..found.start() + url.len()) else { continue };
            let spans = spans(grid, start, end, first, last);
            let taken = |span: &LinkSpan| links[..given].iter().any(|link| link.covers(span.row, span.columns.start));
            if !spans.is_empty() && !spans.iter().any(taken) {
                links.push(Link { url: url.to_owned(), spans });
            }
        }
    }
    links
}

/// Links the device has marked. It can hide any address behind any text, so only web addresses count.
fn marked(grid: &Grid, first: Line, last: Line) -> Vec<Link> {
    let mut found: Vec<(Hyperlink, Vec<LinkSpan>)> = Vec::new();
    for line in (first.0..=last.0).map(Line) {
        let row = (line - first).0 as usize;
        for (column, cell) in grid[line][..].iter().enumerate() {
            if cell.extra.is_none() {
                continue;
            }
            let Some(link) = cell.hyperlink() else { continue };
            if notice::is_mark(&link) || !is_web_address(link.uri()) {
                continue;
            }
            let index = found.iter().rposition(|(other, _)| *other == link).unwrap_or_else(|| {
                found.push((link, Vec::new()));
                found.len() - 1
            });
            let spans = &mut found[index].1;
            match spans.last_mut().filter(|span| span.row == row && span.columns.end == column) {
                Some(span) => span.columns.end += 1,
                None => spans.push(LinkSpan { row, columns: column..column + 1 }),
            }
        }
    }
    found.into_iter().map(|(link, spans)| Link { url: link.uri().to_owned(), spans }).collect()
}

/// The cells from `start` to `end`, row by row, as far as they are in view.
fn spans(grid: &Grid, start: Point, end: Point, first: Line, last: Line) -> Vec<LinkSpan> {
    let lines = start.line.max(first).0..=end.line.min(last).0;
    let columns = |line: Line| {
        let left = if line == start.line { start.column } else { Column(0) };
        let right = if line == end.line { end.column } else { grid.last_column() };
        left.0..right.0 + 1
    };
    lines.map(Line).map(|line| LinkSpan { row: (line - first).0 as usize, columns: columns(line) }).collect()
}

fn is_web_address(url: &str) -> bool {
    let host = |scheme: &str| {
        let head = url.get(..scheme.len())?;
        head.eq_ignore_ascii_case(scheme).then(|| &url[scheme.len()..])
    };
    let host = host("http://").or_else(|| host("https://"));
    host.is_some_and(|host| host.starts_with(|c: char| c.is_alphanumeric() || c == '['))
}

/// Leaves out what ends the sentence around an address, and a closing bracket that was opened before it.
fn without_punctuation(url: &str) -> &str {
    let mut url = url;
    loop {
        let count = |c: char| url.matches(c).count();
        let shorter = match url.chars().next_back() {
            Some('.' | ',' | ';' | ':' | '!' | '?') => &url[..url.len() - 1],
            Some(')') if count(')') > count('(') => &url[..url.len() - 1],
            _ => return url,
        };
        url = shorter;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Terminal;

    /// Row, first column and end column of each part of a link.
    type Spans = Vec<(usize, usize, usize)>;

    fn links(columns: usize, text: &str) -> Vec<(String, Spans)> {
        let mut terminal = Terminal::new(columns, 6, 100);
        terminal.feed(text.as_bytes());
        let links = terminal.snapshot().links.into_iter();
        let spans = |spans: Vec<LinkSpan>| {
            spans.into_iter().map(|span| (span.row, span.columns.start, span.columns.end)).collect()
        };
        links.map(|link| (link.url, spans(link.spans))).collect()
    }

    #[test]
    fn addresses_in_text_are_links_without_the_punctuation_around_them() {
        let found =
            links(80, "see (http://a.b/c_(d)), or HTTPS://x.y/?q=1. not http:// ftp://z\r\nhttp://[fe80::1]:80/i");
        assert_eq!(
            found,
            [
                ("http://a.b/c_(d)".into(), vec![(0, 5, 21)]),
                ("HTTPS://x.y/?q=1".into(), vec![(0, 27, 43)]),
                ("http://[fe80::1]:80/i".into(), vec![(1, 0, 21)]),
            ]
        );
    }

    #[test]
    fn an_address_that_wraps_is_one_link() {
        assert_eq!(links(10, "ab http://host/path"), [("http://host/path".into(), vec![(0, 3, 10), (1, 0, 9)])]);
    }

    #[test]
    fn an_address_partly_out_of_view_is_whole() {
        let mut terminal = Terminal::new(10, 2, 100);
        terminal.feed(b"http://host/a/long/path/x");
        let links = terminal.snapshot().links;
        assert_eq!(links[0].url, "http://host/a/long/path/x");
        assert_eq!(links[0].spans[0].row, 0);
    }

    #[test]
    fn marked_links_count_only_when_they_lead_to_the_web() {
        let text = "\x1b]8;;https://a.b/\x1b\\docs\x1b]8;;\x1b\\ \x1b]8;;file:///etc\x1b\\file\x1b]8;;\x1b\\";
        assert_eq!(links(40, text), [("https://a.b/".into(), vec![(0, 0, 4)])]);
    }

    #[test]
    fn a_marked_link_wins_over_an_address_in_its_text() {
        let text = "\x1b]8;;https://real.example/\x1b\\http://shown.example\x1b]8;;\x1b\\";
        assert_eq!(links(40, text), [("https://real.example/".into(), vec![(0, 0, 20)])]);
    }
}
