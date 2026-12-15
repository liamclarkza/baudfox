//! Windows.

use std::io;
use std::os::windows::io::AsRawHandle;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serial2::os::windows::{CommTimeouts, DCB};
use serial2::{CharSize, KeepSettings, SerialPort};
use windows_sys::Win32::Devices::Communication::{
    COMSTAT, ClearCommError, GetCommModemStatus, MS_CTS_ON, MS_DSR_ON, MS_RING_ON, MS_RLSD_ON, PURGE_RXABORT,
    PURGE_TXABORT, PurgeComm,
};
use windows_sys::Win32::Foundation::{ERROR_OPERATION_ABORTED, ERROR_TIMEOUT};

use super::device::{Device, READ_WAIT, WRITE_WAIT};
use crate::settings::{DataBits, FlowControl, LineSettings, Parity, StopBits};
use crate::transport::ModemStatus;

const XON: i8 = 0x11;
const XOFF: i8 = 0x13;

struct WindowsDevice {
    port: SerialPort,
    /// Windows cannot be asked for the state of these, only told.
    lines: Mutex<Lines>,
    /// The most to hand over at once, so that a write is usually done well before its time is up.
    write_size: AtomicUsize,
}

#[derive(Clone, Copy)]
struct Lines {
    dtr: bool,
    rts: bool,
    /// The driver moves RTS itself, for flow control.
    rts_is_automatic: bool,
}

/// `path` is a name such as `COM12`. The serial2 crate adds the prefix that names above COM9 need.
pub(super) fn open(path: &str) -> io::Result<Box<dyn Device>> {
    let name = path.strip_prefix(r"\\.\").unwrap_or(path);
    // Windows opens a serial port for one program at a time.
    let port = SerialPort::open(name, KeepSettings)?;
    // Plain limits for a whole read or write. The serial2 crate would ask for the special case in which a read of any
    // size returns at the first byte, which not everything that offers a COM port gets right. Wine does not.
    port.set_windows_timeouts(&CommTimeouts {
        read_interval_timeout: 0,
        read_total_timeout_multiplier: 0,
        read_total_timeout_constant: milliseconds(READ_WAIT),
        write_total_timeout_multiplier: 0,
        write_total_timeout_constant: milliseconds(WRITE_WAIT),
    })?;
    let settings = port.get_configuration()?;
    let dcb = settings.as_raw_dbc();
    let lines = Lines {
        dtr: control(dcb, DTR_CONTROL) != CONTROL_DISABLE,
        rts: control(dcb, RTS_CONTROL) != CONTROL_DISABLE,
        rts_is_automatic: false,
    };
    Ok(Box::new(WindowsDevice { port, lines: Mutex::new(lines), write_size: AtomicUsize::new(1) }))
}

// The bit fields of a DCB, from winbase.h.
const CONTINUE_ON_XOFF: u32 = 1 << 7;
const ABORT_ON_ERROR: u32 = 1 << 14;
const DTR_CONTROL: u32 = 4;
const RTS_CONTROL: u32 = 12;
const CONTROL_DISABLE: u32 = 0;
const CONTROL_ENABLE: u32 = 1;
const CONTROL_HANDSHAKE: u32 = 2;

fn control(dcb: &DCB, shift: u32) -> u32 {
    (dcb._bitfield >> shift) & 0b11
}

fn set_control(dcb: &mut DCB, shift: u32, value: u32) {
    dcb._bitfield = dcb._bitfield & !(0b11 << shift) | value << shift;
}

fn milliseconds(time: Duration) -> u32 {
    u32::try_from(time.as_millis()).unwrap_or(u32::MAX)
}

fn on_or_off(on: bool) -> u32 {
    if on { CONTROL_ENABLE } else { CONTROL_DISABLE }
}

fn check(result: windows_sys::core::BOOL) -> io::Result<()> {
    if result == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// A read or write that ran out of time, or that was stopped by `interrupt`, did nothing.
fn nothing_if_stopped(result: io::Result<usize>) -> io::Result<usize> {
    match result {
        Err(error) if error.kind() == io::ErrorKind::TimedOut && error.raw_os_error().is_none() => Ok(0),
        Err(error) if error.raw_os_error() == Some(ERROR_OPERATION_ABORTED.cast_signed()) => Ok(0),
        Err(error) if error.raw_os_error() == Some(ERROR_TIMEOUT.cast_signed()) => Ok(0),
        result => result,
    }
}

impl WindowsDevice {
    fn lines(&self) -> MutexGuard<'_, Lines> {
        self.lines.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How much the driver holds in each direction.
    fn queues(&self) -> io::Result<COMSTAT> {
        let mut status = COMSTAT::default();
        let mut errors = 0;
        // SAFETY: the handle is open for as long as `self`, and the pointers are to values that outlive the call.
        check(unsafe { ClearCommError(self.port.as_raw_handle(), &mut errors, &mut status) })?;
        Ok(status)
    }

    fn read_some(&self, buffer: &mut [u8]) -> io::Result<usize> {
        match self.port.read(buffer) {
            Ok(0) => Err(io::ErrorKind::UnexpectedEof.into()),
            result => nothing_if_stopped(result),
        }
    }
}

impl Device for WindowsDevice {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        // A read waits until it has all it asked for. So ask for one byte, and then for what else is there.
        let (first, rest) = buffer.split_at_mut(1);
        if self.read_some(first)? == 0 {
            return Ok(0);
        }
        // An error here is met again by the next read. This byte has arrived.
        let waiting = self.queues().map_or(0, |status| status.cbInQue as usize).min(rest.len());
        let more = if waiting == 0 { 0 } else { self.read_some(&mut rest[..waiting]).unwrap_or(0) };
        Ok(1 + more)
    }

    fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        let size = bytes.len().min(self.write_size.load(Ordering::Relaxed));
        nothing_if_stopped(self.port.write(&bytes[..size]))
    }

    fn interrupt(&self) {
        // SAFETY: the handle is open for as long as `self`.
        unsafe { PurgeComm(self.port.as_raw_handle(), PURGE_RXABORT | PURGE_TXABORT) };
    }

    fn configure(&self, settings: &LineSettings) -> io::Result<()> {
        let mut line = self.port.get_configuration()?;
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

        let mut lines = self.lines();
        let automatic = settings.flow_control == FlowControl::RtsCts;
        let dcb = line.as_raw_dbc_mut();
        // Setting the line up also sets DTR and RTS. Keep them as they are: many boards reset when DTR changes.
        set_control(dcb, DTR_CONTROL, on_or_off(lines.dtr));
        // The serial2 crate asks for the RS-485 mode here, in which RTS is on only while sending.
        set_control(dcb, RTS_CONTROL, if automatic { CONTROL_HANDSHAKE } else { on_or_off(lines.rts) });
        // Otherwise one garbled character stops everything until the error is cleared.
        dcb._bitfield &= !ABORT_ON_ERROR;
        dcb._bitfield |= CONTINUE_ON_XOFF;
        (dcb.XonChar, dcb.XoffChar) = (XON, XOFF);
        self.port.set_configuration(&line)?;
        lines.rts_is_automatic = automatic;
        // The driver turns it on whenever it has room for more.
        lines.rts |= automatic;

        // What the line carries in 20 ms.
        let size = (settings.baud_rate / 500).clamp(1, 4096);
        self.write_size.store(size as usize, Ordering::Relaxed);
        Ok(())
    }

    fn modem_status(&self) -> io::Result<ModemStatus> {
        let mut bits = 0;
        // SAFETY: the handle is open for as long as `self`, and the pointer is to a number that outlives the call.
        check(unsafe { GetCommModemStatus(self.port.as_raw_handle(), &mut bits) })?;
        let lines = *self.lines();
        Ok(ModemStatus {
            cts: bits & MS_CTS_ON != 0,
            dsr: bits & MS_DSR_ON != 0,
            dcd: bits & MS_RLSD_ON != 0,
            ri: bits & MS_RING_ON != 0,
            dtr: lines.dtr,
            rts: lines.rts,
        })
    }

    fn set_dtr(&self, on: bool) -> io::Result<()> {
        let mut lines = self.lines();
        self.port.set_dtr(on)?;
        lines.dtr = on;
        Ok(())
    }

    fn set_rts(&self, on: bool) -> io::Result<()> {
        let mut lines = self.lines();
        if !lines.rts_is_automatic {
            self.port.set_rts(on)?;
            lines.rts = on;
        }
        Ok(())
    }

    fn set_break(&self, on: bool) -> io::Result<()> {
        self.port.set_break(on)
    }

    fn output_pending(&self) -> io::Result<bool> {
        Ok(self.queues()?.cbOutQue > 0)
    }

    fn discard_output(&self) -> io::Result<()> {
        self.port.discard_output_buffer()
    }
}
