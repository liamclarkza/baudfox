//! Keeps two sessions from writing into one log file: two adapters of the same kind are plugged in at the same second
//! with a hub, and their logs would have the same name.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

static IN_USE: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

fn in_use() -> MutexGuard<'static, Option<HashSet<PathBuf>>> {
    IN_USE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The path of a log that no other session of this program writes to, until this is dropped.
pub struct LogName(PathBuf);

impl LogName {
    /// Takes `wanted`, or if another session has it, the same with " (2)" and so on.
    pub fn reserve(wanted: &Path) -> Self {
        let mut in_use = in_use();
        let in_use = in_use.get_or_insert_default();
        let mut path = wanted.to_owned();
        let mut number = 2;
        while !in_use.insert(path.clone()) {
            let stem = wanted.file_stem().unwrap_or_default().to_string_lossy();
            let extension = wanted.extension().map(|extension| format!(".{}", extension.to_string_lossy()));
            path = wanted.with_file_name(format!("{stem} ({number}){}", extension.unwrap_or_default()));
            number += 1;
        }
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for LogName {
    fn drop(&mut self) {
        if let Some(in_use) = &mut *in_use() {
            in_use.remove(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_free_again_once_it_is_given_back() {
        let wanted = Path::new("/logs/board.log");
        let first = LogName::reserve(wanted);
        let second = LogName::reserve(wanted);
        assert_eq!((first.path(), second.path()), (wanted, Path::new("/logs/board (2).log")));
        drop(first);
        assert_eq!(LogName::reserve(wanted).path(), wanted);
    }
}
