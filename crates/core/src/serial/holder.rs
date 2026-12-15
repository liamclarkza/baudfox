//! Finds out which programs have a device open, to name them when a port is busy.

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Holder {
    pub(super) pid: u32,
    pub(super) command: String,
}

/// The programs that have the device open, as far as we may look. Can take a second or two.
#[cfg(target_os = "macos")]
pub(super) fn find(path: &str) -> Vec<Holder> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let mut lsof = Command::new("/usr/sbin/lsof");
    lsof.args(["-w", "-F", "pc", "--", path]);
    if let Some(name) = path.strip_prefix("/dev/cu.") {
        lsof.arg(format!("/dev/tty.{name}"));
    }
    let child = lsof.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn();
    let Ok(mut child) = child else { return Vec::new() };
    // It can hang on a network volume that does not answer. Its output is far smaller than the pipe's buffer.
    let deadline = Instant::now() + Duration::from_secs(3);
    while let Ok(None) = child.try_wait() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Vec::new();
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut output = Vec::new();
    if let Some(mut stdout) = child.stdout.take() {
        let _ = stdout.read_to_end(&mut output);
    }
    parse_lsof(&String::from_utf8_lossy(&output))
}

/// Reads `lsof -F pc`: a line `p<pid>` and a line `c<command>` for each program, among others.
#[cfg(target_os = "macos")]
fn parse_lsof(output: &str) -> Vec<Holder> {
    let mut holders = Vec::new();
    let mut pid = None;
    for line in output.lines() {
        if let Some(number) = line.strip_prefix('p') {
            pid = number.parse().ok();
        } else if let (Some(command), Some(pid)) = (line.strip_prefix('c'), pid) {
            holders.push(Holder { pid, command: command.to_owned() });
        }
    }
    holders
}

/// The programs that have the device open. Only those of the same user can be looked into.
#[cfg(target_os = "linux")]
pub(super) fn find(path: &str) -> Vec<Holder> {
    use std::fs;
    let Ok(device) = fs::canonicalize(path) else { return Vec::new() };
    let Ok(processes) = fs::read_dir("/proc") else { return Vec::new() };
    let holds_device = |process: &fs::DirEntry| {
        let files = fs::read_dir(process.path().join("fd")).into_iter().flatten().flatten();
        files.into_iter().any(|file| fs::read_link(file.path()).is_ok_and(|target| target == device))
    };
    processes
        .flatten()
        .filter_map(|process| Some((process.file_name().to_str()?.parse().ok()?, process)))
        .filter(|(_, process)| holds_device(process))
        .map(|(pid, process)| {
            let command = fs::read_to_string(process.path().join("comm")).unwrap_or_default();
            Holder { pid, command: command.trim().to_owned() }
        })
        .collect()
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn programs_are_read_from_lsof() {
        let output = "p812\ncscreen\nf5\np900\ncpython3.12\nf3\nf4\n";
        let names: Vec<_> = parse_lsof(output).into_iter().map(|holder| (holder.pid, holder.command)).collect();
        assert_eq!(names, [(812, "screen".to_owned()), (900, "python3.12".to_owned())]);
        assert!(parse_lsof("").is_empty());
    }
}
