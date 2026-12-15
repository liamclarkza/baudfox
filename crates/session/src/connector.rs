//! How a session gets its connection. Tests and the screenshot tool put made-up devices here.

use std::sync::Arc;

use baudfox_core::ble::{self, CancelToken};
use baudfox_core::ports::{BleProfile, Port, PortKind};
use baudfox_core::serial;
use baudfox_core::settings::LineSettings;
use baudfox_core::transport::{EventSink, Transport, TransportError};

/// An open connection and what it runs over, for the user.
pub struct Connection {
    pub transport: Arc<dyn Transport>,
    /// What follows "Connected to", as in "/dev/ttyUSB0 at 115200 8N1".
    pub description: String,
    /// The Bluetooth LE service that turned out to be the device's UART.
    pub profile: Option<BleProfile>,
}

pub trait Connector: Send + Sync {
    /// Opens the port. Called on a thread of its own, as this can take seconds. When `cancel` is set the result is
    /// not wanted any more.
    fn connect(
        &self,
        port: &Port,
        name: &str,
        line: &LineSettings,
        events: EventSink,
        cancel: &CancelToken,
    ) -> Result<Connection, TransportError>;

    /// Whether something is at the port's path now. Quick.
    fn is_present(&self, port: &Port) -> bool;
}

/// The devices of this computer.
pub struct SystemConnector;

impl Connector for SystemConnector {
    fn connect(
        &self,
        port: &Port,
        name: &str,
        line: &LineSettings,
        events: EventSink,
        cancel: &CancelToken,
    ) -> Result<Connection, TransportError> {
        if let PortKind::BluetoothLe { id, profile, .. } = &port.kind {
            let link = ble::connect_cancellable(id, name, profile.clone(), events, cancel)?;
            Ok(Connection {
                transport: link.transport,
                // Three bytes of each packet are the protocol's.
                description: format!("{name} via {} (MTU {})", link.profile.name, link.payload + 3),
                profile: Some(link.profile),
            })
        } else {
            let transport = serial::open(&port.path, line, events)?;
            Ok(Connection { transport, description: format!("{} at {}", port.path, line.summary()), profile: None })
        }
    }

    fn is_present(&self, port: &Port) -> bool {
        port.is_present()
    }
}
