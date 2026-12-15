//! Bluetooth LE UARTs: finding them, and talking to them as a byte stream.
//!
//! Nothing here touches Bluetooth until [`Scanner::start`] or [`connect`] is called. That matters on macOS,
//! where the first use shows the permission prompt, and where the system ends a program that uses Bluetooth
//! without an `NSBluetoothAlwaysUsageDescription` in its `Info.plist`.
//!
//! Any number of scanners and connections can be in use at once, and ending one does not affect the others. A device has
//! one connection at a time, though: the systems keep one link to it for the whole program, so that a second connection
//! would be cut off by the end of the first. [`connect`] therefore waits for an earlier attempt at the same device, or
//! for an earlier connection to finish closing, and fails with [`TransportError::Busy`] if the device stays connected.
//! On Linux other programs share the link as well: disconnecting here also disconnects them, and the other way round.

mod cancel;
mod claims;
mod link;
mod profiles;
mod queue;
mod radio;
mod scan;

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;

use std::sync::{Arc, OnceLock, mpsc};

use tokio::runtime::{Builder, Handle, Runtime};

use crate::ports::BleProfile;
use crate::transport::{EventSink, Transport, TransportError};

pub use cancel::CancelToken;
pub use profiles::{built_in, hm10, match_profile, microchip, nordic_uart, short_uuid, ublox};
pub use scan::{Discovery, ScanState, ScanUpdate, Scanner};

/// An open Bluetooth LE UART.
pub struct BleConnection {
    pub transport: Arc<dyn Transport>,
    /// The service in use. When `connect` was not given a profile, this is the one it detected; remembering it
    /// skips the guess next time.
    pub profile: BleProfile,
    /// Bytes that fit in one write when the connection was made. For display: the transport splits writes itself.
    pub payload: usize,
}

/// Connects to a device and starts listening to its UART service.
///
/// `id` is [`Discovery::id`], from this run or an earlier one on the same computer; a device not seen in this run
/// is scanned for. `name` is used in error texts. `profile` is the service to use; `None` takes a
/// known one if the device has it, and otherwise the first service that looks like a UART. If the characteristics of the
/// service are not the ones in `profile`, or do not allow what they are for, others in the same service are used.
///
/// Blocks: typically for a second or two, for about half a minute when the device is out of range, and longer while
/// the system asks the user to allow Bluetooth or to pair, or while another attempt at the same device is under way. All
/// time limits together come to about three minutes. Call it from a thread that may wait, and use
/// [`connect_cancellable`] where a user may change their mind. Dropping the connection it returns disconnects.
///
/// `events` is called from a thread of the connection's own, possibly before this function has returned. When it is told
/// `Closed`, the device can be connected to again.
pub fn connect(
    id: &str,
    name: &str,
    profile: Option<BleProfile>,
    events: EventSink,
) -> Result<BleConnection, TransportError> {
    connect_cancellable(id, name, profile, events, &CancelToken::new())
}

/// Like [`connect`], and ends with an error soon after `cancel` is cancelled.
///
/// "Soon" is at once while waiting, and otherwise as long as the system needs to disconnect, at most about five seconds.
/// The device is then free for another attempt. If the connection was made at the same moment it is returned all the
/// same, and dropping it disconnects.
pub fn connect_cancellable(
    id: &str,
    name: &str,
    profile: Option<BleProfile>,
    events: EventSink,
    cancel: &CancelToken,
) -> Result<BleConnection, TransportError> {
    let (reply, result) = mpsc::sync_channel(1);
    let (id, name, cancel) = (id.to_owned(), name.to_owned(), cancel.clone());
    // On the runtime rather than this thread, so that a panic inside the Bluetooth library ends as an error.
    runtime()?.spawn(async move {
        let _ = reply.send(radio::connect(&id, &name, profile.as_ref(), events, &cancel).await);
    });
    result.recv().unwrap_or_else(|_| Err(TransportError::Other("Bluetooth stopped working unexpectedly.".into())))
}

/// The threads that run Bluetooth, started on first use and kept for the life of the program.
fn runtime() -> Result<&'static Handle, TransportError> {
    static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("bluetooth")
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map(Runtime::handle)
        .map_err(|error| TransportError::Other(format!("Bluetooth could not be started: {error}.")))
}
