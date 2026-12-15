//! Turns the system's errors into something the user can act on.

use std::io;

use crate::settings::LineSettings;
use crate::transport::TransportError;

pub(super) const DISCONNECTED: &str = "The device was disconnected.";

/// What an error from the system means for a serial port.
enum Cause {
    Missing,
    Busy,
    #[cfg(unix)]
    Denied,
    Rejected,
    Other,
}

pub(super) fn check(settings: &LineSettings) -> Result<(), TransportError> {
    if settings.baud_rate == 0 {
        return Err(TransportError::Unsupported("The baud rate must be more than 0.".to_owned()));
    }
    Ok(())
}

pub(super) fn opening(path: &str, error: &io::Error) -> TransportError {
    match cause(error) {
        Cause::Missing => {
            TransportError::NotFound(format!("There is no device at {path}. Check that it is plugged in."))
        }
        Cause::Busy => TransportError::Busy(busy(path)),
        #[cfg(unix)]
        Cause::Denied => TransportError::PermissionDenied(denied(path)),
        Cause::Rejected | Cause::Other => TransportError::Other(format!("Could not open {path}: {error}.")),
    }
}

pub(super) fn configuring(settings: &LineSettings, error: &io::Error) -> TransportError {
    match cause(error) {
        Cause::Missing => TransportError::NotFound(DISCONNECTED.to_owned()),
        Cause::Rejected => {
            TransportError::Unsupported(format!("The device does not accept {}.{}", settings.summary(), detail(error)))
        }
        _ => TransportError::Other(format!("Could not set {}: {error}.", settings.summary())),
    }
}

/// Our own errors say what the device would have accepted. The system's say "invalid argument".
fn detail(error: &io::Error) -> String {
    error.get_ref().map(|detail| format!(" {detail}")).unwrap_or_default()
}

/// Why the connection ended.
pub(super) fn lost(error: &io::Error) -> String {
    match cause(error) {
        Cause::Missing => DISCONNECTED.to_owned(),
        #[cfg(windows)]
        _ if is_unplugged(error) => DISCONNECTED.to_owned(),
        _ => format!("The connection to the device failed: {error}."),
    }
}

/// What Windows drivers answer on an open port once the device has been pulled out. The same codes mean something
/// else when a port is being opened.
#[cfg(windows)]
fn is_unplugged(error: &io::Error) -> bool {
    use windows_sys::Win32::Foundation as code;
    matches!(
        error.raw_os_error().map(i32::cast_unsigned),
        Some(code::ERROR_ACCESS_DENIED | code::ERROR_OPERATION_ABORTED | code::ERROR_INVALID_HANDLE)
    )
}

#[cfg(unix)]
fn cause(error: &io::Error) -> Cause {
    match error.raw_os_error() {
        Some(libc::ENOENT | libc::ENXIO | libc::ENODEV | libc::EIO) => Cause::Missing,
        Some(libc::EBUSY) => Cause::Busy,
        Some(libc::EACCES | libc::EPERM) => Cause::Denied,
        Some(libc::EINVAL) => Cause::Rejected,
        Some(_) => Cause::Other,
        None => our_cause(error),
    }
}

#[cfg(windows)]
fn cause(error: &io::Error) -> Cause {
    use windows_sys::Win32::Foundation as code;
    let Some(number) = error.raw_os_error() else { return our_cause(error) };
    match number.cast_unsigned() {
        code::ERROR_FILE_NOT_FOUND
        | code::ERROR_PATH_NOT_FOUND
        | code::ERROR_GEN_FAILURE
        | code::ERROR_BAD_COMMAND
        | code::ERROR_SEM_TIMEOUT
        | code::ERROR_NO_SUCH_DEVICE
        | code::ERROR_DEVICE_NOT_CONNECTED
        | code::ERROR_DEV_NOT_EXIST
        | code::ERROR_DEVICE_REMOVED => Cause::Missing,
        // Windows gives a port to one program at a time, and refuses it to the next as if it were forbidden.
        code::ERROR_ACCESS_DENIED | code::ERROR_SHARING_VIOLATION => Cause::Busy,
        code::ERROR_INVALID_PARAMETER | code::ERROR_NOT_SUPPORTED => Cause::Rejected,
        _ => Cause::Other,
    }
}

/// The errors this module's neighbours make themselves.
fn our_cause(error: &io::Error) -> Cause {
    match error.kind() {
        io::ErrorKind::UnexpectedEof => Cause::Missing,
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput => Cause::Rejected,
        _ => Cause::Other,
    }
}

#[cfg(unix)]
fn busy(path: &str) -> String {
    use super::holder::{Holder, find};
    let holders = find(path);
    let others: Vec<String> = holders
        .iter()
        .filter(|holder| holder.pid != std::process::id())
        .map(|Holder { pid, command }| format!("{command} (process {pid})"))
        .collect();
    if !others.is_empty() {
        format!("{path} is in use by {}. Close it there and try again.", others.join(", "))
    } else if !holders.is_empty() {
        format!("{path} is already open in this program.")
    } else if cfg!(target_os = "linux") {
        // Programs of other users cannot be looked into. The usual one looks for modems on every new port.
        format!(
            "{path} is in use by another program. If the device was just plugged in, \
             ModemManager may be looking at it: try again in a few seconds."
        )
    } else {
        format!("{path} is in use by another program. Close it there and try again.")
    }
}

#[cfg(windows)]
fn busy(path: &str) -> String {
    format!("{path} is in use by another program. Close it there and try again.")
}

#[cfg(target_os = "macos")]
fn denied(path: &str) -> String {
    format!("The system does not allow this program to open {path}.")
}

#[cfg(target_os = "linux")]
fn denied(path: &str) -> String {
    use std::os::unix::fs::MetadataExt;
    let Ok(device) = std::fs::metadata(path) else { return format!("You do not have permission to open {path}.") };
    // Some distributions keep their own groups in the second file.
    let groups = ["/etc/group", "/usr/lib/group"].map(|file| std::fs::read_to_string(file).unwrap_or_default());
    let user = std::env::var("USER").unwrap_or_default();
    permission::advice(path, device.mode(), device.gid(), &groups.join("\n"), &user)
}

/// What to do about a port that the user may not open.
#[cfg(any(target_os = "linux", all(test, unix)))]
mod permission {
    /// `groups` is in the format of `/etc/group`.
    pub(super) fn advice(path: &str, mode: u32, gid: u32, groups: &str, user: &str) -> String {
        const GROUP_READ_WRITE: u32 = 0o060;
        let denied = format!("You do not have permission to open {path}.");
        if gid == 0 || mode & GROUP_READ_WRITE != GROUP_READ_WRITE {
            return format!("{denied} Only the administrator (root) may; a udev rule can change that.");
        }
        let Some((group, members)) = groups.lines().find_map(|line| {
            let mut fields = line.split(':');
            let (name, id, members) = (fields.next()?, fields.nth(1)?, fields.next().unwrap_or_default());
            (id.parse() == Ok(gid)).then_some((name, members))
        }) else {
            return format!("{denied} It belongs to group number {gid}, which you are not in.");
        };
        if !user.is_empty() && members.split(',').any(|member| member.trim() == user) {
            return format!("{denied} You were added to the group {group}: log out and in again for that to count.");
        }
        format!(
            "{denied} It belongs to the group {group}. To join, run \
             \"sudo usermod -aG {group} $USER\" in a terminal, then log out and in again."
        )
    }

    #[cfg(test)]
    mod tests {
        use super::advice;

        const GROUPS: &str = "root:x:0:\ndialout:x:20:ann,ben\nuucp:x:986:\n";

        #[test]
        fn the_group_to_join_is_named_with_the_command() {
            let text = advice("/dev/ttyUSB0", 0o20660, 986, GROUPS, "cat");
            assert!(text.contains("the group uucp") && text.contains("sudo usermod -aG uucp $USER"), "{text}");
        }

        #[test]
        fn a_member_is_told_to_log_in_again() {
            let text = advice("/dev/ttyUSB0", 0o20660, 20, GROUPS, "ben");
            assert!(text.contains("dialout") && text.contains("log out") && !text.contains("usermod"), "{text}");
            assert!(advice("/dev/ttyUSB0", 0o20660, 20, GROUPS, "").contains("usermod"));
        }

        #[test]
        fn nobody_is_told_to_join_the_root_group() {
            for (mode, gid) in [(0o20660, 0), (0o20600, 20)] {
                let text = advice("/dev/ttyS0", mode, gid, GROUPS, "cat");
                assert!(text.contains("root") && !text.contains("usermod"), "{text}");
            }
            assert!(advice("/dev/ttyS0", 0o20660, 5, GROUPS, "cat").contains("group number 5"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    const UNPLUGGED: [i32; 6] = [5, 6, 22, 31, 995, 1167];
    #[cfg(unix)]
    const UNPLUGGED: [i32; 3] = [libc::EIO, libc::ENXIO, libc::ENODEV];

    #[test]
    fn a_device_pulled_out_of_an_open_port_was_disconnected() {
        for code in UNPLUGGED {
            assert_eq!(lost(&io::Error::from_raw_os_error(code)), DISCONNECTED, "error {code}");
        }
        let other = lost(&io::Error::other("strange"));
        assert!(other.contains("failed: strange"), "{other}");
    }

    #[cfg(windows)]
    #[test]
    fn a_port_refused_on_opening_is_busy() {
        assert!(matches!(opening("COM3", &io::Error::from_raw_os_error(5)), TransportError::Busy(_)));
    }
}
