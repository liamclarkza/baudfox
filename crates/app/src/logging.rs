//! Where warnings and errors go: the terminal the app was started from, and a file for when there was none.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use log::{Level, LevelFilter, Log, Metadata, Record};

/// How large the file may grow before a new one is started. The one before it is kept, so there are at most two of these.
const MAX_FILE_BYTES: u64 = 1_000_000;

/// Sends the `log` macros to standard error and to [`log_file`], and records panics there too.
///
/// Warnings and errors are kept. `BAUDFOX_LOG` set to `info`, `debug` or `trace` keeps more of the app's own messages.
/// Call once, first thing. A log file that cannot be written is done without.
pub fn init() {
    let own = std::env::var("BAUDFOX_LOG").ok().and_then(|level| level.parse().ok()).unwrap_or(LevelFilter::Warn);
    let logger = Logger { own, file: Mutex::new(LogFile::new(log_file(), MAX_FILE_BYTES)) };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(own.max(LevelFilter::Warn));
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |panic| {
        log::error!("{panic}");
        default_hook(panic);
    }));
}

/// The app's own log, for bug reports. Session logs are somewhere else and the user's business.
///
/// What was written before it is in a file of the same name with `.1` after it, if there was that much.
pub fn log_file() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return Some(directories::BaseDirs::new()?.home_dir().join("Library/Logs/Baudfox/baudfox.log"));
    }
    Some(directories::ProjectDirs::from("dev", "baudfox", "Baudfox")?.data_local_dir().join("baudfox.log"))
}

struct Logger {
    /// How much of the app's own messages to keep. Other crates are kept to warnings.
    own: LevelFilter,
    file: Mutex<LogFile>,
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        // gpui warns of every font that is not there, and asking is how gpui-kit and the theme find out.
        if metadata.target() == "gpui::text_system" && metadata.level() >= Level::Warn {
            return false;
        }
        metadata.level() <= Level::Warn || (metadata.target().starts_with("baudfox") && metadata.level() <= self.own)
    }

    fn log(&self, record: &Record) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let seconds = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |since| since.as_secs_f64());
        let line = format!("{seconds:.3} {:5} {}: {}\n", record.level(), record.target(), record.args());
        // Neither a closed standard error nor a full disk is a reason to stop.
        _ = std::io::stderr().write_all(line.as_bytes());
        if let Ok(mut file) = self.file.lock() {
            file.append(&line);
        }
    }

    fn flush(&self) {}
}

/// Opened by the first message, so that a run without trouble leaves no file behind.
struct LogFile {
    /// `None` once it turned out that nothing can be written there.
    path: Option<PathBuf>,
    open: Option<OpenFile>,
    max_bytes: u64,
}

struct OpenFile {
    file: File,
    bytes: u64,
}

impl LogFile {
    fn new(path: Option<PathBuf>, max_bytes: u64) -> Self {
        Self { path, open: None, max_bytes }
    }

    fn append(&mut self, line: &str) {
        let Some(path) = &self.path else { return };
        if self.open.is_none() {
            self.open = open(path).ok();
        }
        if self.open.as_ref().is_some_and(|open| open.bytes > 0 && open.bytes + line.len() as u64 > self.max_bytes) {
            // Closed first: Windows may not move a file that is open.
            self.open = None;
            self.open = start_afresh(path).ok();
        }
        match &mut self.open {
            Some(open) => {
                if open.file.write_all(line.as_bytes()).is_ok() {
                    open.bytes += line.len() as u64;
                }
            }
            // Not tried again with every message.
            None => self.path = None,
        }
    }
}

fn open(path: &Path) -> std::io::Result<OpenFile> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let file = OpenOptions::new().append(true).create(true).open(path)?;
    let bytes = file.metadata()?.len();
    Ok(OpenFile { file, bytes })
}

/// Moves the file out of the way, over the one moved before it, and opens an empty one.
fn start_afresh(path: &Path) -> std::io::Result<OpenFile> {
    if std::fs::rename(path, previous(path)).is_err() {
        // Better to lose what is in it than to let it grow without end.
        File::create(path)?;
    }
    open(path)
}

fn previous(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("baudfox-log-{}-{name}", std::process::id())).join("baudfox.log")
    }

    #[test]
    fn the_file_appears_with_the_first_message_and_is_added_to() {
        let path = scratch("append");
        let mut file = LogFile::new(Some(path.clone()), 100);
        assert!(!path.exists());
        file.append("one\n");
        LogFile::new(Some(path.clone()), 100).append("two\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "one\ntwo\n");
        // Windows does not remove a file that is open.
        drop(file);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_file_from_an_earlier_run_that_is_full_is_set_aside() {
        let path = scratch("large");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let crash = format!("{}the panic to report\n", "x".repeat(100));
        std::fs::write(&path, &crash).unwrap();
        LogFile::new(Some(path.clone()), 100).append("new\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
        assert_eq!(std::fs::read_to_string(previous(&path)).unwrap(), crash);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_long_run_fills_two_files_and_no_more() {
        let path = scratch("long");
        let mut file = LogFile::new(Some(path.clone()), 100);
        for number in 100..200 {
            file.append(&format!("message {number}\n"));
        }
        let (last, before) =
            (std::fs::read_to_string(&path).unwrap(), std::fs::read_to_string(previous(&path)).unwrap());
        assert!(last.len() <= 100 && before.len() <= 100);
        assert!(last.ends_with("message 199\n"));
        // Nothing is lost between the two.
        let numbers: Vec<u32> =
            (before + &last).lines().map(|line| line.rsplit(' ').next().unwrap().parse().unwrap()).collect();
        assert!(numbers.len() > 8 && numbers.windows(2).all(|pair| pair[1] == pair[0] + 1), "{numbers:?}");
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 2);
        drop(file);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_place_that_cannot_be_written_is_done_without() {
        let mut file = LogFile::new(Some(std::env::temp_dir()), 100);
        file.append("lost\n");
        LogFile::new(None, 100).append("lost\n");
    }
}
