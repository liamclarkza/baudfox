//! Numbers and paths as the user reads them.

use std::path::Path;
use std::time::Duration;

/// "5 bytes", "1.2 KB", "34 MB". A KB is 1024 bytes.
pub fn byte_count(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes == 1 {
        return "1 byte".into();
    }
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    // What would be rounded to 1024 is one of the next unit.
    while value >= 1023.5 && unit + 1 < UNITS.len() {
        value /= 1024.;
        unit += 1;
    }
    if value < 9.95 { format!("{value:.1} {}", UNITS[unit]) } else { format!("{value:.0} {}", UNITS[unit]) }
}

/// "11 KB/s".
pub fn rate(bytes: u64, time: Duration) -> String {
    format!("{}/s", byte_count((bytes as f64 / time.as_secs_f64().max(0.001)) as u64))
}

/// A path with the user's folder written as `~`, to keep messages short. Windows has no such habit.
pub fn home_relative(path: &Path) -> String {
    let home = if cfg!(windows) { None } else { std::env::home_dir() };
    match home.as_deref().and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// An error's text without the number that Rust puts after the system's own words: "No such file or directory".
pub(crate) fn without_code(error: impl std::fmt::Display) -> String {
    let mut text = error.to_string();
    while let Some(start) = text.find(" (os error ") {
        let Some(length) = text[start..].find(')') else { break };
        text.replace_range(start..=start + length, "");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_numbers_are_left_out() {
        let error = std::io::Error::from_raw_os_error(2);
        let text = without_code(format!("Could not read fw.bin: {error}."));
        assert!(
            text.starts_with("Could not read fw.bin: ") && text.ends_with('.') && !text.contains("os error"),
            "{text}"
        );
        assert_eq!(without_code("plain (text)"), "plain (text)");
    }

    #[test]
    fn byte_counts_read_well_at_every_size() {
        let cases = [
            (0, "0 bytes"),
            (1, "1 byte"),
            (1023, "1023 bytes"),
            (1024, "1.0 KB"),
            (1229, "1.2 KB"),
            (10 * 1024, "10 KB"),
            (1024 * 1024 - 1, "1.0 MB"),
            (34 << 20, "34 MB"),
            (u64::MAX, "16777216 TB"),
        ];
        for (bytes, text) in cases {
            assert_eq!(byte_count(bytes), text);
        }
        assert_eq!(rate(22_528, Duration::from_secs(2)), "11 KB/s");
    }
}
