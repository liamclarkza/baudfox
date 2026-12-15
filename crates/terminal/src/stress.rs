//! Everything at once, in no sensible order: whatever a device sends and a user does, nothing may panic and
//! the snapshot has to hold together.

use crate::*;

/// A small generator, so that a failure can be repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % limit
    }

    fn output(&mut self) -> Vec<u8> {
        const TEXT: [&str; 12] = [
            "log line ",
            "\r\n",
            "\n",
            "\r",
            "\t",
            "端末",
            "e\u{301}",
            "\u{1F600}",
            "http://host/path ",
            "\x08",
            "\u{301}",
            "\x07",
        ];
        const FINAL: &[u8] = b"ABCDEFGHIJKLMPSTXZ`abcdefghlmnqrsu@";
        const PRIVATE: [u16; 12] = [1, 3, 6, 7, 12, 25, 47, 1047, 1049, 2004, 2026, 1000];
        if self.below(100) == 0 {
            return TEXT[self.below(TEXT.len())].repeat(5_000).into_bytes();
        }
        match self.below(10) {
            0..=4 => TEXT[self.below(TEXT.len())].repeat(1 + self.below(12)).into_bytes(),
            5 => (0..self.below(20)).map(|_| self.below(256) as u8).collect(),
            6 => {
                let mode = PRIVATE[self.below(PRIVATE.len())];
                format!("\x1b[?{mode}{}", ["h", "l", "$p"][self.below(3)]).into_bytes()
            }
            7 => {
                let escape = [
                    "\x1b7", "\x1b8", "\x1bM", "\x1bD", "\x1bE", "\x1b(0", "\x1b#8", "\x1bH", "\x1b[4h", "\x1b[4l",
                    "\x1bc",
                ];
                escape[self.below(escape.len())].into()
            }
            8 => {
                let sequence = [
                    "\x1b]8;;http://a.b\x07",
                    "\x1b]8;;\x07",
                    "\x1b]2;title\x07",
                    "\x1b]4;1;?\x07",
                    "\x1b[3J",
                    "\x1b]",
                ];
                sequence[self.below(sequence.len())].into()
            }
            _ => {
                let last = char::from(FINAL[self.below(FINAL.len())]);
                let number = |random: &mut Self| [0, 1, 2, 3, 5, 24, 80, 999, 65535][random.below(9)];
                format!("\x1b[{};{}{last}", number(self), number(self)).into_bytes()
            }
        }
    }
}

fn check(snapshot: &Snapshot, rows: usize) {
    assert_eq!(snapshot.lines.len(), rows);
    assert_eq!(snapshot.scroll.visible_lines, rows);
    assert!(snapshot.scroll.first_line + rows <= snapshot.scroll.total_lines);
    let inside = |columns: &std::ops::Range<usize>| columns.start < columns.end && columns.end <= snapshot.columns;
    for line in &snapshot.lines {
        let (mut column, mut byte) = (0, 0);
        for run in &line.runs {
            assert_eq!((run.columns.start, run.text.start), (column, byte));
            let characters = line.text[run.text.clone()].chars().count();
            assert!(run.combined || characters * run.cell_width == run.columns.len());
            (column, byte) = (run.columns.end, run.text.end);
        }
        assert!(column <= snapshot.columns && byte == line.text.len());
        assert!(line.selection.iter().chain(&line.matches).chain(&line.current_match).all(inside));
    }
    if let Some(cursor) = snapshot.cursor {
        assert!(cursor.row < rows && cursor.column + cursor.width <= snapshot.columns);
    }
    for block in &snapshot.notices {
        assert!(block.columns <= snapshot.columns && block.rows > 0);
        assert!(block.row <= rows as i32 && block.row + block.rows as i32 >= 0);
    }
    assert!(snapshot.links.iter().flat_map(|link| &link.spans).all(|span| span.row < rows && inside(&span.columns)));
}

#[test]
fn nothing_a_device_sends_or_a_user_does_breaks_the_terminal() {
    let kinds = [SelectionKind::Simple, SelectionKind::Word, SelectionKind::Line, SelectionKind::Block];
    for seed in 1..=60 {
        let mut random = Random(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed));
        let mut terminal = Terminal::new(1 + random.below(40), 1 + random.below(12), random.below(60));
        for _ in 0..400 {
            let at = CellPosition {
                row: random.below(30) as i32 - 10,
                column: random.below(50),
                right_half: random.below(2) == 0,
            };
            match random.below(40) {
                0 => terminal.resize(1 + random.below(60), 1 + random.below(20)),
                1 => terminal.notice(&"notice 端 ".repeat(random.below(12))),
                2 => terminal.start_selection(kinds[random.below(4)], at),
                3..=5 => terminal.extend_selection(at),
                6 => terminal.select_all(),
                7 => terminal.scroll_lines(random.below(40) as i32 - 20),
                8 => {
                    let options = SearchOptions { regex: random.below(2) == 0, case_sensitive: false };
                    terminal.set_search(["o", "端", "l.*n", "x*"][random.below(4)], options).unwrap();
                }
                9 => drop(terminal.search_next()),
                10 => drop(terminal.search_previous()),
                11 => match random.below(6) {
                    0 => terminal.clear_screen(),
                    1 => terminal.clear_scrollback(),
                    2 => terminal.reset(),
                    _ => terminal.set_scrollback(random.below(80)),
                },
                12 => drop(terminal.advance_search(random.below(30))),
                _ => {
                    let output = random.output();
                    terminal.feed(&output);
                }
            }
            check(&terminal.snapshot(), terminal.rows());
            terminal.selected_text();
            if let Some(status) = terminal.search_status() {
                assert!(status.current.is_none_or(|current| (1..=status.matches).contains(&current)));
            }
            terminal.take_answers();
        }
    }
}

/// The counts kept for the scrollback have to be those of a search from scratch.
#[test]
fn the_search_count_stays_right_as_output_arrives() {
    for seed in 1..=60 {
        let mut random = Random(0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(seed));
        let mut terminal = Terminal::new(5 + random.below(30), 1 + random.below(10), random.below(100));
        terminal.set_search("o", SearchOptions::default()).unwrap();
        for step in 0..150 {
            match random.below(20) {
                0 => terminal.resize(5 + random.below(40), 1 + random.below(20)),
                1 => terminal.notice("one or more"),
                2 => terminal.set_scrollback(random.below(150)),
                _ => {
                    let output = random.output();
                    terminal.feed(&output);
                }
            }
            terminal.advance_search(usize::MAX);
            let count = terminal.search_status().unwrap();
            assert!(count.complete);
            let current = count.current;
            terminal.set_search("o", SearchOptions::default()).unwrap();
            terminal.advance_search(usize::MAX);
            assert_eq!(
                terminal.search_status().unwrap().matches,
                count.matches,
                "seed {seed}, step {step}, {current:?}"
            );
        }
    }
}
