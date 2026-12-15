//! Made-up devices, for the screenshot tool and the tests. Nothing here touches a device or the user's settings.

use std::sync::Arc;

use baudfox_core::ble::{Discovery, ScanState, ScanUpdate, nordic_uart};
use baudfox_core::ports::{Port, PortChange, PortKind, UsbInfo};
use baudfox_core::store::{RememberedBleDevice, SettingsStore};
use baudfox_session::fake::{FakeConnector, FakeDevice};
use gpui_kit::{App, AppContext as _, Entity, Global};
use tempfile::TempDir;

use crate::workspace::Workspace;

/// A port on a USB adapter with one port.
pub const ADAPTER: &str = "/dev/cu.usbserial-A50285BI";
/// The first port of a debugger that has two.
pub const DEBUGGER: &str = "/dev/cu.usbmodem0010502";
/// A pseudo-terminal, which is not in the list.
pub const PATH: &str = "/dev/ttys004";

/// The settings' folder, which goes with the app.
struct Folder(#[expect(dead_code, reason = "deleted when dropped")] TempDir);

impl Global for Folder {}

pub struct Demo {
    pub workspace: Entity<Workspace>,
    pub connector: Arc<FakeConnector>,
}

impl Demo {
    /// A workspace with a few ports, none of them open.
    pub fn new(cx: &mut App) -> Self {
        let demo = Self::without_ports(cx);
        demo.workspace.update(cx, |workspace, cx| {
            workspace.store().remember_ble_device(RememberedBleDevice {
                id: "5F2A9C1E-7D34-4B8A-9E60-3C1D5A7B2F48".into(),
                name: "Weather Station".into(),
                profile: Some(nordic_uart()),
            });
            let ports = ports();
            workspace.ports_changed(PortChange { added: ports.clone(), ports, removed: Vec::new() }, cx);
        });
        demo
    }

    pub fn without_ports(cx: &mut App) -> Self {
        let folder = TempDir::new().expect("a folder for settings");
        let store = Arc::new(SettingsStore::open(folder.path().join("settings.json")));
        // For the manual's pictures there is a home folder to write in.
        let own_home = std::env::var_os("BAUDFOX_DEMO_HOME").and(std::env::home_dir());
        let home = own_home.unwrap_or_else(|| folder.path().to_owned());
        store.update_preferences(|preferences| {
            preferences.receive_folder = Some(home.join("Downloads"));
            preferences.log_folder = Some(home.join("Documents/Baudfox Logs"));
            // A picture should not depend on when it is taken.
            preferences.cursor_blink = false;
        });
        cx.set_global(Folder(folder));
        let connector = Arc::new(FakeConnector::default());
        let workspace = cx.new(|cx| Workspace::new(store, connector.clone(), cx));
        Self { workspace, connector }
    }

    pub fn device(&self, path: &str) -> Arc<FakeDevice> {
        self.connector.device(path)
    }

    /// Selects a port and starts connecting it.
    pub fn connect(&self, path: &str, cx: &mut App) {
        self.workspace.update(cx, |workspace, cx| {
            let port = workspace.ports().iter().find(|port| port.path == path).cloned();
            let port = port.unwrap_or_else(|| Port::from_path(path));
            workspace.select(&port.identity(), cx);
            if let Some(session) = workspace.selected_session().cloned() {
                crate::workspace::connect(&session, cx);
            }
        });
    }
}

fn usb(path: &str, info: UsbInfo) -> Port {
    Port { path: path.into(), kind: PortKind::Usb(info) }
}

/// The ports of the demo.
pub fn ports() -> Vec<Port> {
    let debugger = |interface| UsbInfo {
        vendor_id: 0x1366,
        product_id: 0x0105,
        serial_number: Some("001050271849".into()),
        manufacturer: Some("SEGGER".into()),
        product: Some("J-Link".into()),
        interface: Some(interface),
        location: Some("1-1.2".into()),
        ..UsbInfo::default()
    };
    vec![
        usb(DEBUGGER, debugger(0)),
        usb("/dev/cu.usbmodem0010504", debugger(2)),
        usb(
            ADAPTER,
            UsbInfo {
                vendor_id: 0x0403,
                product_id: 0x6001,
                serial_number: Some("A50285BI".into()),
                manufacturer: Some("FTDI".into()),
                product: Some("FT232R USB UART".into()),
                location: Some("1-2".into()),
                ..UsbInfo::default()
            },
        ),
        usb(
            "/dev/cu.SLAB_USBtoUART",
            UsbInfo {
                vendor_id: 0x10C4,
                product_id: 0xEA60,
                serial_number: Some("0001".into()),
                manufacturer: Some("Silicon Labs".into()),
                product: Some("CP2102 USB to UART Bridge Controller".into()),
                location: Some("1-3".into()),
                ..UsbInfo::default()
            },
        ),
        Port { path: "/dev/cu.HC-05".into(), kind: PortKind::BluetoothClassic },
    ]
}

/// What a board prints when it starts, in colour.
pub const BOOT_LOG: &str = "\x1b[32mI (27) boot: ESP-IDF v5.3.1 2nd stage bootloader\x1b[0m\r\n\
\x1b[32mI (31) boot: chip revision: v0.2\x1b[0m\r\n\
\x1b[32mI (45) boot.esp32s3: SPI Flash Size : 8MB\x1b[0m\r\n\
\x1b[33mW (312) wifi: no saved credentials, starting access point\x1b[0m\r\n\
\x1b[32mI (498) net: listening on 192.168.4.1, see http://192.168.4.1/status\x1b[0m\r\n\
\x1b[31mE (731) sensor: bus 0 did not answer, retrying\x1b[0m\r\n\
\x1b[32mI (842) sensor: bus 0 ready, 3 devices\x1b[0m\r\n\
\r\n\
Type 'help' to get the list of commands.\r\n\
\x1b[1mweather>\x1b[0m ";

/// What a scan for Bluetooth LE devices has found.
pub fn discoveries() -> ScanUpdate {
    let device = |id: &str, name: &str, rssi, uart: bool| Discovery {
        id: id.into(),
        name: name.into(),
        rssi: Some(rssi),
        profile: uart.then(nordic_uart),
        connectable: None,
    };
    ScanUpdate {
        state: ScanState::Scanning,
        discoveries: vec![
            device("5F2A9C1E-7D34-4B8A-9E60-3C1D5A7B2F48", "Weather Station", -52, true),
            device("A1B7E2D4-0C55-4F19-8B21-6E9D3F4A7C10", "Motor Controller", -67, true),
            device("0D3C8F76-92AE-4D60-B1F7-58C2E1A49B33", "Thermometer", -74, false),
            device("C9E41B08-3F6D-47A2-A5D8-1B7F60E2D955", "Door Sensor", -88, false),
            device("77A0D5C3-E816-4C2B-9F34-D20B8E6A1F57", "", -93, false),
        ],
    }
}
