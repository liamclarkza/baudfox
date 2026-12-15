//! Keeps the computer from going to sleep by itself while a device is connected, for those who want it. The display may
//! still turn off.

/// Holds the computer awake until it is dropped.
pub struct Awake {
    _hold: platform::Hold,
}

impl Awake {
    /// `None` if the system has no way to do it, which is logged.
    pub fn hold() -> Option<Self> {
        match platform::Hold::new() {
            Ok(hold) => Some(Self { _hold: hold }),
            Err(error) => {
                log::warn!("The computer cannot be kept awake: {error}");
                None
            }
        }
    }
}

/// Shown by the tools that list what keeps the computer awake. Windows has no place for it.
#[cfg(not(windows))]
const REASON: &str = "A serial device is connected";

#[cfg(target_os = "macos")]
mod platform {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    /// `NSActivityIdleSystemSleepDisabled`
    const NO_IDLE_SLEEP: u64 = 1 << 20;

    /// What `NSProcessInfo` gives for an activity, until it is told that the activity has ended.
    pub struct Hold(Retained<AnyObject>);

    impl Hold {
        pub fn new() -> Result<Self, &'static str> {
            let reason = std::ffi::CString::new(super::REASON).map_err(|_| "no reason")?;
            // SAFETY: documented methods with the types they take. The C string outlives the call that copies it.
            unsafe {
                let reason: Retained<AnyObject> = msg_send![class!(NSString), stringWithUTF8String: reason.as_ptr()];
                let process: Retained<AnyObject> = msg_send![class!(NSProcessInfo), processInfo];
                Ok(Self(msg_send![&process, beginActivityWithOptions: NO_IDLE_SLEEP, reason: &*reason]))
            }
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: the object came from `beginActivityWithOptions:reason:` and is given back once.
            unsafe {
                let process: Retained<AnyObject> = msg_send![class!(NSProcessInfo), processInfo];
                let _: () = msg_send![&process, endActivity: &*self.0];
            }
        }
    }
}

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};

    /// The state belongs to the thread that sets it, which is always the one that runs the interface.
    pub struct Hold;

    impl Hold {
        pub fn new() -> Result<Self, &'static str> {
            // SAFETY: takes flags and returns the state before, or 0.
            let before = unsafe { SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED) };
            if before == 0 { Err("Windows refused") } else { Ok(Self) }
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            // SAFETY: as above.
            unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use std::io;
    use std::process::{Child, Command, Stdio};

    /// A `systemd-inhibit` that lasts until its input ends. That happens when this is dropped, and also if the app
    /// crashes.
    pub struct Hold(Child);

    impl Hold {
        pub fn new() -> io::Result<Self> {
            let child = Command::new("systemd-inhibit")
                .args(["--what=idle", "--who=Baudfox", &format!("--why={}", super::REASON), "cat"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            Ok(Self(child))
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            drop(self.0.stdin.take());
            let _ = self.0.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the system then stays awake cannot be seen from here, only that it takes and gives back the hold.
    #[test]
    fn the_hold_is_taken_and_given_back() {
        for _ in 0..3 {
            drop(Awake::hold());
        }
    }
}
