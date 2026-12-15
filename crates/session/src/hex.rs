//! The bytes that went each way, for the hex view.

use std::collections::VecDeque;
use std::time::{Duration, SystemTime};

const MAX_ENTRIES: usize = 4000;
const MAX_BYTES: usize = 4 << 20;

/// Reads this close together are shown as one, until it has this many bytes.
const MERGE_WITHIN: Duration = Duration::from_millis(50);
const MERGED_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Received,
    Sent,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HexEntry {
    /// Counts up, and stays the same while bytes are added.
    pub id: u64,
    pub direction: Direction,
    pub at: SystemTime,
    pub bytes: Vec<u8>,
}

/// The newest bytes of a session in both directions, oldest first.
#[derive(Default)]
pub struct HexLog {
    entries: VecDeque<HexEntry>,
    bytes: usize,
    next_id: u64,
}

impl HexLog {
    pub fn entries(&self) -> &VecDeque<HexEntry> {
        &self.entries
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    pub(crate) fn push(&mut self, direction: Direction, bytes: &[u8], at: SystemTime) {
        if bytes.is_empty() {
            return;
        }
        self.bytes += bytes.len();
        match self.entries.back_mut() {
            Some(last)
                if last.direction == direction
                    && last.bytes.len() + bytes.len() <= MERGED_BYTES
                    && at.duration_since(last.at).unwrap_or_default() < MERGE_WITHIN =>
            {
                last.bytes.extend_from_slice(bytes);
            }
            _ => {
                for part in bytes.chunks(MERGED_BYTES) {
                    self.entries.push_back(HexEntry { id: self.next_id, direction, at, bytes: part.to_vec() });
                    self.next_id += 1;
                }
            }
        }
        while self.entries.len() > MAX_ENTRIES || self.bytes > MAX_BYTES {
            let Some(oldest) = self.entries.pop_front() else { break };
            self.bytes -= oldest.bytes.len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_close_together_are_one_entry() {
        let mut log = HexLog::default();
        let at = |ms| SystemTime::UNIX_EPOCH + Duration::from_millis(ms);
        log.push(Direction::Received, b"ab", at(0));
        log.push(Direction::Received, b"c", at(40));
        log.push(Direction::Sent, b"x", at(41));
        log.push(Direction::Received, b"d", at(42));
        log.push(Direction::Received, b"e", at(200));
        let seen: Vec<_> = log.entries().iter().map(|entry| entry.bytes.as_slice()).collect();
        assert_eq!(seen, [b"abc".as_slice(), b"x", b"d", b"e"]);
    }

    #[test]
    fn the_oldest_go_when_there_are_too_many() {
        let mut log = HexLog::default();
        for second in 0..5000 {
            log.push(Direction::Received, b"ab", SystemTime::UNIX_EPOCH + Duration::from_secs(second));
        }
        assert_eq!((log.entries().len(), log.entries()[0].id), (MAX_ENTRIES, 1000));
        log.push(Direction::Sent, &vec![0; 2 * MAX_BYTES], SystemTime::now());
        assert!(log.entries().len() <= MAX_ENTRIES);
        assert_eq!(log.bytes, log.entries().iter().map(|entry| entry.bytes.len()).sum::<usize>());
    }
}
