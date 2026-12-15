//! Serial ports: opening one and keeping bytes flowing both ways.
//!
//! [`open`] gives a [`Transport`] with three threads behind it. One reads, polls the modem lines and delivers every
//! event; one writes what is queued and sends breaks; one drives DTR and RTS. What differs between systems is
//! behind the `Device` trait.

use std::sync::Arc;

use crate::settings::{LineSettings, LineStateOnOpen};
use crate::transport::{EventSink, Transport, TransportError};

mod device;
mod errors;
#[cfg(unix)]
mod holder;
mod link;
#[cfg(all(test, unix))]
mod pty_tests;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as system;
#[cfg(windows)]
use windows as system;

/// Opens a serial port, for this program alone, and starts delivering its events.
///
/// `path` is a [`Port::path`](crate::ports::Port::path) that is not a Bluetooth LE one. Pseudo-terminals open at any
/// line settings, carry plain bytes, and report no modem lines.
///
/// Blocks: usually for milliseconds, but for seconds when a Bluetooth device is out of range or a driver is slow,
/// and while finding out who has a busy port. Call it on a thread of its own.
///
/// Events can arrive before this returns, starting with the state of the modem lines. `events` is called on the
/// thread that reads the port, so data waits while it runs: hand the event on and return. It may call any method
/// of the transport, `close` included. Dropping the transport closes it.
pub fn open(path: &str, settings: &LineSettings, events: EventSink) -> Result<Arc<dyn Transport>, TransportError> {
    errors::check(settings)?;
    let device = system::open(path).map_err(|error| errors::opening(path, &error))?;
    device.configure(settings).map_err(|error| errors::configuring(settings, &error))?;
    for (line, on) in [("DTR", settings.dtr_on_open), ("RTS", settings.rts_on_open)] {
        let on = match on {
            LineStateOnOpen::Assert => true,
            LineStateOnOpen::Deassert => false,
            LineStateOnOpen::Leave => continue,
        };
        // A pseudo-terminal has no such lines, and a device whose lines cannot be set still carries data.
        if let Err(error) = if line == "DTR" { device.set_dtr(on) } else { device.set_rts(on) } {
            log::debug!("{path}: could not set {line}: {error}");
        }
    }
    Ok(Arc::new(link::Link::start(device, settings.clone(), events)?))
}
