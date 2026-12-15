//! What a serial port of any system can do.

use std::io;
use std::time::Duration;

use crate::settings::LineSettings;
use crate::transport::ModemStatus;

/// How long a read waits for something to arrive. Also the time between looks at the modem lines.
pub(super) const READ_WAIT: Duration = Duration::from_millis(50);

/// How long a write waits for room, which flow control can withhold for ever. A cancelled write returns after this.
pub(super) const WRITE_WAIT: Duration = Duration::from_millis(100);

/// An open port. Dropping it makes the port free to be opened again.
///
/// An error from `read` or `write` means that the connection is lost.
pub(super) trait Device: Send + Sync {
    /// Returns what has arrived, as soon as anything has, or 0 after [`READ_WAIT`].
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize>;

    /// Hands the driver as much of `bytes` as it takes, or returns 0 when it took nothing for [`WRITE_WAIT`].
    fn write(&self, bytes: &[u8]) -> io::Result<usize>;

    /// Makes a read and a write in progress return early.
    fn interrupt(&self);

    /// Sets the line up, leaving DTR and RTS as they are. Does not wait for output.
    /// After an error the line can be left half way between two settings.
    fn configure(&self, settings: &LineSettings) -> io::Result<()>;

    fn modem_status(&self) -> io::Result<ModemStatus>;
    fn set_dtr(&self, on: bool) -> io::Result<()>;
    fn set_rts(&self, on: bool) -> io::Result<()>;
    fn set_break(&self, on: bool) -> io::Result<()>;

    /// Whether the driver still has bytes to send.
    fn output_pending(&self) -> io::Result<bool>;

    /// Drops what `output_pending` is about. Some drivers cannot, and do nothing without saying so.
    fn discard_output(&self) -> io::Result<()>;
}
