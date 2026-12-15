//! macOS and Linux.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, IsTerminal, PipeReader, PipeWriter, Write};
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::time::Duration;

use libc::c_int;
use serial2::{CharSize, SerialPort, Settings};

use super::device::{Device, READ_WAIT, WRITE_WAIT};
use crate::settings::{DataBits, FlowControl, LineSettings, Parity, StopBits};
use crate::transport::ModemStatus;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(target_os = "macos")]
use macos as system;

const XON: u8 = 0x11;
const XOFF: u8 = 0x13;

struct UnixDevice {
    port: SerialPort,
    /// False for a pseudo-terminal, which has no baud rate, framing or modem lines either.
    is_serial_line: bool,
    /// Readable once the device is being closed, which ends any wait.
    interrupted: PipeReader,
    interrupter: PipeWriter,
}

pub(super) fn open(path: &str) -> io::Result<Box<dyn Device>> {
    let file = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOCTTY | libc::O_NONBLOCK).open(path)?;
    if !file.is_terminal() {
        return Err(io::Error::other("it is not a serial port"));
    }
    claim(&file)?;
    let is_serial_line = modem_bits(file.as_raw_fd()).is_ok();
    if is_serial_line {
        system::lower_latency(&file);
    }
    let mut port = SerialPort::from(OwnedFd::from(file));
    // Waiting is done here, for the device and for `interrupt` at once.
    port.set_read_timeout(Duration::ZERO)?;
    port.set_write_timeout(Duration::ZERO)?;
    let (interrupted, interrupter) = io::pipe()?;
    Ok(Box::new(UnixDevice { port, is_serial_line, interrupted, interrupter }))
}

/// Keeps other programs out, and fails if one is there already.
fn claim(file: &File) -> io::Result<()> {
    // Terminal programs agree on this lock. It is also the only one that counts for a pseudo-terminal on macOS.
    if let Err(TryLockError::WouldBlock) = file.try_lock() {
        return Err(io::Error::from_raw_os_error(libc::EBUSY));
    }
    // This one makes every later open fail, except the administrator's.
    ioctl(file.as_raw_fd(), system::TIOCEXCL, 0)
}

impl Drop for UnixDevice {
    fn drop(&mut self) {
        // A program that this one is just starting has a copy of the descriptor for a moment, which would keep
        // both claims alive after ours is closed.
        let fd = self.port.as_raw_fd();
        let _ = ioctl(fd, system::TIOCNXCL, 0);
        // SAFETY: no memory is passed.
        unsafe { libc::flock(fd, libc::LOCK_UN) };
    }
}

impl UnixDevice {
    /// Waits until the device is ready for `events`, up to `limit`. False if it is not, or on an interrupt.
    fn wait(&self, events: libc::c_short, limit: Duration) -> io::Result<bool> {
        let entry = |fd: RawFd, events| libc::pollfd { fd, events, revents: 0 };
        let mut entries = [entry(self.port.as_raw_fd(), events), entry(self.interrupted.as_raw_fd(), libc::POLLIN)];
        // SAFETY: the pointer and the length describe an array that outlives the call.
        let result = unsafe { libc::poll(entries.as_mut_ptr(), 2, limit.as_millis() as c_int) };
        if result < 0 {
            let error = io::Error::last_os_error();
            return if error.kind() == io::ErrorKind::Interrupted { Ok(false) } else { Err(error) };
        }
        // Errors and hang-ups count as ready: the read or write that follows finds out what happened.
        Ok(entries[0].revents != 0 && entries[1].revents == 0)
    }
}

/// Whether nothing was there to read, or no room to write.
fn is_not_ready(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted)
}

impl Device for UnixDevice {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        if !self.wait(libc::POLLIN, READ_WAIT)? {
            return Ok(0);
        }
        // Drivers hand out data in small pieces. Take all there is at once.
        let mut count = 0;
        while count < buffer.len() {
            match self.port.read(&mut buffer[count..]) {
                Ok(0) if count == 0 => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(0) => break,
                Ok(more) => count += more,
                Err(error) if count == 0 && !is_not_ready(&error) => return Err(error),
                // Anything serious shows again on the next read.
                Err(_) => break,
            }
        }
        Ok(count)
    }

    fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        if !self.wait(libc::POLLOUT, WRITE_WAIT)? {
            return Ok(0);
        }
        match self.port.write(bytes) {
            Err(error) if is_not_ready(&error) => Ok(0),
            result => result,
        }
    }

    fn interrupt(&self) {
        let _ = (&self.interrupter).write_all(&[0]);
    }

    fn configure(&self, settings: &LineSettings) -> io::Result<()> {
        let mut wanted = self.port.get_configuration()?;
        lay_out(&mut wanted, settings)?;
        system::set_line(&self.port, &wanted, settings.baud_rate)?;
        if self.is_serial_line { system::check_line(&self.port, &wanted) } else { Ok(()) }
    }

    fn modem_status(&self) -> io::Result<ModemStatus> {
        let bits = modem_bits(self.port.as_raw_fd())?;
        Ok(ModemStatus {
            cts: bits & libc::TIOCM_CTS != 0,
            dsr: bits & libc::TIOCM_DSR != 0,
            dcd: bits & libc::TIOCM_CAR != 0,
            ri: bits & libc::TIOCM_RNG != 0,
            dtr: bits & libc::TIOCM_DTR != 0,
            rts: bits & libc::TIOCM_RTS != 0,
        })
    }

    fn set_dtr(&self, on: bool) -> io::Result<()> {
        self.port.set_dtr(on)
    }

    fn set_rts(&self, on: bool) -> io::Result<()> {
        self.port.set_rts(on)
    }

    fn set_break(&self, on: bool) -> io::Result<()> {
        self.port.set_break(on)
    }

    fn output_pending(&self) -> io::Result<bool> {
        let mut count: c_int = 0;
        ioctl_int(self.port.as_raw_fd(), system::TIOCOUTQ, &mut count)?;
        Ok(count > 0)
    }

    fn discard_output(&self) -> io::Result<()> {
        self.port.discard_output_buffer()
    }
}

/// Fills in everything but the baud rate of a standard terminal line for raw bytes.
fn lay_out(line: &mut Settings, settings: &LineSettings) -> io::Result<()> {
    line.set_raw();
    line.set_baud_rate(settings.baud_rate)?;
    line.set_char_size(match settings.data_bits {
        DataBits::Five => CharSize::Bits5,
        DataBits::Six => CharSize::Bits6,
        DataBits::Seven => CharSize::Bits7,
        DataBits::Eight => CharSize::Bits8,
    });
    line.set_parity(match settings.parity {
        Parity::None => serial2::Parity::None,
        Parity::Even => serial2::Parity::Even,
        Parity::Odd => serial2::Parity::Odd,
    });
    line.set_stop_bits(match settings.stop_bits {
        StopBits::One => serial2::StopBits::One,
        StopBits::Two => serial2::StopBits::Two,
    });
    line.set_flow_control(match settings.flow_control {
        FlowControl::None => serial2::FlowControl::None,
        FlowControl::RtsCts => serial2::FlowControl::RtsCts,
        FlowControl::XonXoff => serial2::FlowControl::XonXoff,
    });
    let raw = line.as_termios_mut();
    // Receive, whatever the carrier detect line says.
    raw.c_cflag |= libc::CREAD | libc::CLOCAL;
    raw.c_cflag &= !system::OTHER_LINE_MODES;
    // Show garbled characters instead of dropping them: they tell that the baud rate is wrong.
    raw.c_iflag &= !(libc::IGNPAR | libc::IXANY);
    raw.c_cc[libc::VSTART] = XON;
    raw.c_cc[libc::VSTOP] = XOFF;
    Ok(())
}

fn modem_bits(fd: RawFd) -> io::Result<c_int> {
    let mut bits = 0;
    ioctl_int(fd, system::TIOCMGET, &mut bits)?;
    Ok(bits)
}

/// For requests that take no argument, or a number.
fn ioctl(fd: RawFd, request: libc::c_ulong, argument: c_int) -> io::Result<()> {
    // SAFETY: no memory is passed.
    check(unsafe { libc::ioctl(fd, request as _, argument) })
}

/// For requests that read or write one `int`.
fn ioctl_int(fd: RawFd, request: libc::c_ulong, value: &mut c_int) -> io::Result<()> {
    // SAFETY: the pointer is to an `int`, which is what these requests use.
    check(unsafe { libc::ioctl(fd, request as _, std::ptr::from_mut(value)) })
}

fn check(result: c_int) -> io::Result<()> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;

    use serial2::{SerialPort, Settings};

    use super::check;

    // From <sys/ttycom.h>.
    pub(super) const TIOCEXCL: libc::c_ulong = 0x2000_740D;
    pub(super) const TIOCNXCL: libc::c_ulong = 0x2000_740E;
    pub(super) const TIOCMGET: libc::c_ulong = 0x4004_746A;
    pub(super) const TIOCOUTQ: libc::c_ulong = 0x4004_7473;

    // From <IOKit/serial/ioss.h>.
    const IOSSDATALAT: libc::c_ulong = 0x8008_5400;
    const IOSSIOSPEED: libc::c_ulong = 0x8008_5402;

    /// DTR/DSR flow control, from <sys/termios.h>.
    pub(super) const OTHER_LINE_MODES: libc::tcflag_t = 0x0004_0000 | 0x0008_0000;

    /// The rates that can be set the ordinary way.
    const POSIX_RATES: [u32; 22] = [
        50, 75, 110, 134, 150, 200, 300, 600, 1_200, 1_800, 2_400, 4_800, 7_200, 9_600, 14_400, 19_200, 28_800, 38_400,
        57_600, 76_800, 115_200, 230_400,
    ];

    /// Has the driver pass on received bytes after a millisecond. Not every driver can.
    pub(super) fn lower_latency(file: &File) {
        let microseconds: libc::c_ulong = 1_000;
        // SAFETY: the request reads one `unsigned long`.
        let _ = check(unsafe { libc::ioctl(file.as_raw_fd(), IOSSDATALAT, &raw const microseconds) });
    }

    /// Sets the line without waiting for output, which flow control could hold up for ever.
    pub(super) fn set_line(port: &SerialPort, wanted: &Settings, baud_rate: u32) -> io::Result<()> {
        let standard = POSIX_RATES.contains(&baud_rate);
        let mut raw = *wanted.as_termios();
        if !standard {
            // Any other rate needs the call below, after one that the first call accepts.
            (raw.c_ispeed, raw.c_ospeed) = (libc::B9600, libc::B9600);
        }
        // SAFETY: the pointer is to a complete `termios`.
        check(unsafe { libc::tcsetattr(port.as_raw_fd(), libc::TCSANOW, &raw const raw) })?;
        if standard {
            return Ok(());
        }
        let speed = libc::speed_t::from(baud_rate);
        // SAFETY: the request reads one `speed_t`.
        match check(unsafe { libc::ioctl(port.as_raw_fd(), IOSSIOSPEED, &raw const speed) }) {
            // A pseudo-terminal has no rate to set.
            Err(error) if error.raw_os_error() == Some(libc::ENOTTY) => Ok(()),
            result => result,
        }
    }

    /// Drivers here refuse what they cannot do.
    pub(super) fn check_line(_: &SerialPort, _: &Settings) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs::File;
    use std::io;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;

    use serial2::{SerialPort, Settings};

    use super::check;

    pub(super) const TIOCEXCL: libc::c_ulong = libc::TIOCEXCL as _;
    pub(super) const TIOCNXCL: libc::c_ulong = libc::TIOCNXCL as _;
    pub(super) const TIOCMGET: libc::c_ulong = libc::TIOCMGET as _;
    pub(super) const TIOCOUTQ: libc::c_ulong = libc::TIOCOUTQ as _;

    /// Mark and space parity.
    pub(super) const OTHER_LINE_MODES: libc::tcflag_t = libc::CMSPAR;

    /// Has a USB adapter pass on received bytes at once; FTDI chips otherwise sit on them for 16 ms.
    pub(super) fn lower_latency(file: &File) {
        /// The device number that the kernel gives to USB serial adapters.
        const TTY_USB: u32 = 188;
        /// `struct serial_struct` from <linux/serial.h> as numbers: the fifth one holds the flags.
        const FLAGS: usize = 4;
        const ASYNC_LOW_LATENCY: u32 = 1 << 13;

        if file.metadata().map(|device| libc::major(device.rdev())).ok() != Some(TTY_USB) {
            return;
        }
        // Larger than the structure, which is 72 bytes at most.
        let mut info = [0_u32; 32];
        // SAFETY: both requests use less than the size of `info`, and any content is valid for it.
        let _ =
            check(unsafe { libc::ioctl(file.as_raw_fd(), libc::TIOCGSERIAL as _, info.as_mut_ptr()) }).and_then(|()| {
                info[FLAGS] |= ASYNC_LOW_LATENCY;
                check(unsafe { libc::ioctl(file.as_raw_fd(), libc::TIOCSSERIAL as _, info.as_ptr()) })
            });
    }

    /// Sets the line without waiting for output, which flow control could hold up for ever.
    pub(super) fn set_line(port: &SerialPort, wanted: &Settings, _: u32) -> io::Result<()> {
        // SAFETY: the pointer is to a complete `termios2`.
        check(unsafe { libc::ioctl(port.as_raw_fd(), libc::TCSETS2 as _, std::ptr::from_ref(wanted.as_termios())) })
    }

    /// Drivers here do not refuse what they cannot do. They set something else, and say so when asked.
    pub(super) fn check_line(port: &SerialPort, wanted: &Settings) -> io::Result<()> {
        const FRAMING: libc::tcflag_t = libc::CSIZE | libc::PARENB | libc::PARODD | libc::CSTOPB;
        let actual = port.get_configuration()?;
        let (actual, wanted) = (actual.as_termios(), wanted.as_termios());
        if actual.c_cflag & FRAMING != wanted.c_cflag & FRAMING {
            return Err(refusal("Its driver does not support these data bits, parity and stop bits.".to_owned()));
        }
        // A clock divider rarely hits a rate exactly. A receiver copes with about this much.
        if actual.c_ospeed.abs_diff(wanted.c_ospeed) > wanted.c_ospeed / 33 {
            return Err(refusal(format!("The nearest baud rate it offers is {}.", actual.c_ospeed)));
        }
        Ok(())
    }

    fn refusal(text: String) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidInput, text)
    }
}
