//! The byte stream a session runs over: a serial port or a Bluetooth LE UART.

use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::settings::LineSettings;

/// Modem lines, as last read from the device or set by us.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ModemStatus {
    pub cts: bool,
    pub dsr: bool,
    pub dcd: bool,
    pub ri: bool,
    pub dtr: bool,
    pub rts: bool,
}

/// What a transport reports while it is open.
#[derive(Clone, Debug, PartialEq)]
pub enum TransportEvent {
    Data {
        at: SystemTime,
        bytes: Vec<u8>,
    },
    Modem(ModemStatus),
    /// Sent once, when the device goes away. Not sent for a close we asked for.
    Closed {
        reason: String,
    },
}

/// Where a transport delivers its events. Called from the transport's own threads, in order.
pub type EventSink = Arc<dyn Fn(TransportEvent) + Send + Sync>;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransportError {
    /// Nothing is at that path, or the Bluetooth device is out of range.
    #[error("{0}")]
    NotFound(String),
    /// Another program has the port; the text names it when that can be found out.
    #[error("{0}")]
    Busy(String),
    /// The system refused access. The text says how to get it (a group on Linux, a privacy setting on macOS).
    #[error("{0}")]
    PermissionDenied(String),
    /// The device or its driver does not accept these settings.
    #[error("{0}")]
    Unsupported(String),
    #[error("{0}")]
    Other(String),
}

/// An open connection. Every method may be called from any thread.
pub trait Transport: Send + Sync {
    /// Queues bytes and returns at once. They are sent in order, with the character and line delays.
    fn write(&self, bytes: &[u8]);

    /// Sends bytes and returns once the device's driver has taken them, or an error once the device is gone.
    /// `paced` applies the character and line delays. For file transfers, which run on a thread of their own.
    fn write_blocking(&self, bytes: &[u8], paced: bool) -> Result<(), TransportError>;

    /// Abandons writes issued so far, so that one held up by flow control returns. Later writes are unaffected.
    fn cancel_pending_writes(&self);

    /// Closes the connection and stops its events. Returns once the device is free to be opened again.
    fn close(&self);

    /// Whether line settings, DTR, RTS and break mean anything here. False for Bluetooth LE,
    /// where the methods below do nothing.
    fn supports_line_control(&self) -> bool;

    /// Changes the line settings. After an error the port is still running with the settings it had.
    fn apply(&self, settings: &LineSettings) -> Result<(), TransportError>;
    fn set_dtr(&self, on: bool);
    fn set_rts(&self, on: bool);
    /// Inverts DTR for a while and puts it back. Returns at once.
    fn pulse_dtr(&self, duration: Duration);
    fn pulse_rts(&self, duration: Duration);
    /// Holds the transmit line low. Returns at once. `drop_dtr` also holds DTR low meanwhile ("long break").
    fn send_break(&self, duration: Duration, drop_dtr: bool);
}
