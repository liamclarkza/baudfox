//! Saving received files. Their names come from the device, so they are not trusted.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use super::{TransferError, TransferFile};

const FALLBACK_NAME: &str = "received.bin";

/// Longest name in bytes. Leaves room below the usual 255 for " (2)" and for the name used while writing.
const MAX_NAME: usize = 200;

/// Saves a received file in `folder` and returns its path. Blocks.
///
/// The name is made safe, and "name (2).ext" is used when "name.ext" exists. The file gets its name only once it
/// is complete: after an error there is nothing in the folder that was not there before.
pub fn save_file(file: &TransferFile, folder: &Path) -> Result<PathBuf, TransferError> {
    let name = safe_file_name(&file.name);
    try_save(file, &name, folder)
        .map_err(|error| TransferError::File(format!("Could not save {name} in {}: {error}.", folder.display())))
}

fn try_save(file: &TransferFile, name: &str, folder: &Path) -> io::Result<PathBuf> {
    let (partial, mut handle) = create_partial(folder)?;
    let written = handle.write_all(&file.data).and_then(|()| sync(&handle));
    if let Some(modified) = file.modified {
        // Not every file system can store every time; the file matters more.
        let _ = handle.set_modified(modified);
    }
    drop(handle);
    let result = written.and_then(|()| claim_name(&partial, name, folder));
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

/// Puts the data on the disk, so that the file is whole when it gets its name. Some network file systems cannot.
fn sync(handle: &File) -> io::Result<()> {
    const ENOTTY: i32 = 25;
    match handle.sync_all() {
        Err(error) if matches!(error.kind(), ErrorKind::Unsupported | ErrorKind::InvalidInput) => Ok(()),
        Err(error) if cfg!(unix) && error.raw_os_error() == Some(ENOTTY) => Ok(()),
        result => result,
    }
}

/// Makes a file to write into, under a name nothing else uses.
fn create_partial(folder: &Path) -> io::Result<(PathBuf, File)> {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    loop {
        let number = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = folder.join(format!(".baudfox-{}-{number}.part", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(handle) => return Ok((path, handle)),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}

/// Moves `partial` to `name`, or to a numbered variant when that is taken.
///
/// Moving replaces what is at the target, so the name is first taken with an empty file, which fails when it
/// exists and needs no more from the file system than that.
fn claim_name(partial: &Path, name: &str, folder: &Path) -> io::Result<PathBuf> {
    for number in 1..10_000 {
        let path = folder.join(numbered(name, number));
        // Windows reports a folder of that name as a refused access.
        if fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
        return match rename(partial, &path) {
            Ok(()) => Ok(path),
            Err(error) => {
                let _ = fs::remove_file(&path);
                Err(error)
            }
        };
    }
    Err(io::Error::new(ErrorKind::AlreadyExists, "too many files have this name"))
}

/// Renames a file, waiting up to a second for another program to let go of it.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut tries = 20;
    loop {
        tries -= 1;
        match fs::rename(from, to) {
            Err(error) if tries > 0 && is_held_by_another_program(&error) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            result => return result,
        }
    }
}

/// Whether a rename failed only because another program has the file open. On Windows a virus scanner opens each
/// new file for a moment; other systems rename open files.
fn is_held_by_another_program(error: &io::Error) -> bool {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    let held = [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION];
    cfg!(windows) && error.raw_os_error().is_some_and(|code| held.contains(&code))
}

/// "fw.bin", "fw (2).bin", "fw (3).bin".
fn numbered(name: &str, number: u32) -> String {
    if number < 2 {
        return name.to_owned();
    }
    let (stem, extension) = split_extension(name);
    format!("{stem} ({number}){extension}")
}

/// The name and its extension with the dot, which may be empty.
fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// Turns a name sent by a device into one that can be used on macOS, Windows and Linux and that stays inside the
/// folder it is saved in. A name of which nothing usable is left becomes "received.bin".
pub fn safe_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or("");
    if last.chars().any(|c| c.is_control() || is_direction_mark(c)) {
        return FALLBACK_NAME.into();
    }
    let last = match last.as_bytes() {
        [drive, b':', ..] if drive.is_ascii_alphabetic() => &last[2..],
        _ => last,
    };
    let replaced = last.replace(['<', '>', ':', '"', '|', '?', '*'], "-");
    // A leading dot would hide the file; Windows drops trailing dots and spaces.
    let trimmed = trim_end(replaced.trim_start_matches(|c: char| c == '.' || c.is_whitespace()));
    if trimmed.is_empty() {
        return FALLBACK_NAME.into();
    }
    let short = shorten(trimmed);
    if is_reserved_on_windows(&short) { format!("_{short}") } else { short }
}

fn trim_end(name: &str) -> &str {
    name.trim_end_matches(|c: char| c == '.' || c.is_whitespace())
}

/// Characters that reorder the text around them, which can make "exe.txt" of a name that ends in "txt.exe".
fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Cuts a long name before its extension.
fn shorten(name: &str) -> String {
    if name.len() <= MAX_NAME {
        return name.to_owned();
    }
    let (stem, extension) = match split_extension(name) {
        (stem, extension) if extension.len() <= 20 => (stem, extension),
        _ => (name, ""),
    };
    let stem = &stem[..stem.floor_char_boundary(MAX_NAME - extension.len())];
    format!("{}{extension}", trim_end(stem))
}

/// Windows opens a device instead of a file for these, whatever the extension.
fn is_reserved_on_windows(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let number = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"));
    number.is_some_and(|n| {
        let mut digits = n.chars();
        matches!((digits.next(), digits.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
    })
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;

    #[test]
    fn names_are_made_safe_for_every_system() {
        for (sent, saved) in [
            ("fw.bin", "fw.bin"),
            ("../../etc/passwd", "passwd"),
            (r"..\..\Windows\win.ini", "win.ini"),
            (r"C:\boot\fw.bin", "fw.bin"),
            ("C:fw.bin", "fw.bin"),
            ("dir/", "dir"),
            ("fw.bin:stream", "fw.bin-stream"),
            ("what?*.txt", "what--.txt"),
            (".bashrc", "bashrc"),
            ("...", "received.bin"),
            ("a/..", "received.bin"),
            ("/", "received.bin"),
            ("", "received.bin"),
            ("C:", "received.bin"),
            ("log. . ", "log"),
            ("up\u{1}date.bin", "received.bin"),
            ("tab\tbed", "received.bin"),
            ("del\u{7F}", "received.bin"),
            ("exe.\u{202E}txt.scr", "received.bin"),
            ("NUL", "_NUL"),
            ("con.txt", "_con.txt"),
            ("aux .log", "_aux .log"),
            ("com1.bin", "_com1.bin"),
            ("LPT².x", "_LPT².x"),
            ("com10.bin", "com10.bin"),
            ("console.txt", "console.txt"),
            ("größe.txt", "größe.txt"),
        ] {
            assert_eq!(safe_file_name(sent), saved, "{sent:?}");
            assert_eq!(safe_file_name(saved), saved, "{sent:?} twice");
        }
    }

    #[test]
    fn long_names_are_cut_before_the_extension() {
        let name = safe_file_name(&format!("{}.bin", "é".repeat(400)));
        assert!(name.len() <= MAX_NAME && name.ends_with("é.bin"), "{name}");
        assert!(safe_file_name(&format!("a.{}", "x".repeat(400))).len() <= MAX_NAME);
    }

    #[test]
    fn a_rename_is_tried_again_while_another_windows_program_has_the_file() {
        for code in [5, 32, 33] {
            assert_eq!(is_held_by_another_program(&io::Error::from_raw_os_error(code)), cfg!(windows), "{code}");
        }
        // A file that does not exist, and a full disk.
        for code in [2, 112] {
            assert!(!is_held_by_another_program(&io::Error::from_raw_os_error(code)), "{code}");
        }
    }

    fn file(name: &str, data: &[u8]) -> TransferFile {
        TransferFile { name: name.into(), data: data.into(), modified: None }
    }

    fn listing(folder: &Path) -> Vec<String> {
        let mut names: Vec<_> =
            fs::read_dir(folder).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn existing_files_are_never_replaced() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("fw.tar.gz"), "mine").unwrap();
        fs::create_dir(folder.path().join("log")).unwrap();
        let first = save_file(&file("fw.tar.gz", b"one"), folder.path()).unwrap();
        save_file(&file("fw.tar.gz", b"two"), folder.path()).unwrap();
        save_file(&file("log", b"three"), folder.path()).unwrap();
        assert_eq!(fs::read(folder.path().join("fw.tar.gz")).unwrap(), b"mine");
        assert_eq!(fs::read(first).unwrap(), b"one");
        assert_eq!(fs::read(folder.path().join("fw.tar (3).gz")).unwrap(), b"two");
        assert_eq!(listing(folder.path()), ["fw.tar (2).gz", "fw.tar (3).gz", "fw.tar.gz", "log", "log (2)"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_nowhere_is_not_followed() {
        let folder = tempfile::tempdir().unwrap();
        let outside = folder.path().join("outside");
        let inside = folder.path().join("in");
        fs::create_dir(&inside).unwrap();
        std::os::unix::fs::symlink(&outside, inside.join("fw.bin")).unwrap();
        assert_eq!(save_file(&file("fw.bin", b"x"), &inside).unwrap(), inside.join("fw (2).bin"));
        assert!(!outside.exists());
    }

    #[test]
    fn the_modification_time_is_kept() {
        let folder = tempfile::tempdir().unwrap();
        let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let path = save_file(&TransferFile { modified: Some(modified), ..file("a", b"") }, folder.path()).unwrap();
        assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), modified);
    }

    #[test]
    fn a_failed_save_leaves_nothing_behind() {
        let folder = tempfile::tempdir().unwrap();
        let missing = folder.path().join("missing");
        let error = save_file(&file("fw.bin", b"x"), &missing).unwrap_err();
        assert!(matches!(error, TransferError::File(_)), "{error}");
        // A partial file that cannot be moved gives its name back.
        assert!(claim_name(&folder.path().join("no-such-part"), "fw.bin", folder.path()).is_err());
        assert_eq!(listing(folder.path()), Vec::<String>::new());
    }
}
