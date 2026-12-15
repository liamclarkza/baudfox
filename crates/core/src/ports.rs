//! What a connection can be made to, and how it is recognised again.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// USB details of a serial port.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct UsbInfo {
    pub vendor_id: u16,
    pub product_id: u16,
    pub serial_number: Option<String>,
    pub manufacturer: Option<String>,
    pub product: Option<String>,
    /// Which of the device's interfaces this port is, for devices with several ports.
    pub interface: Option<u8>,
    /// Which of that interface's ports this is, counted from 0, for chips that have several on one interface.
    pub port_number: Option<u8>,
    /// The USB socket the device is in, for example `1-1.2`: the bus, then the socket on each hub on the way.
    pub location: Option<String>,
    /// Another device that was connected first has the same serial number, so this one is known by its socket.
    /// Set by [`PortWatcher`], which sees the devices come and go.
    pub serial_is_shared: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PortKind {
    Usb(UsbInfo),
    /// A serial port the system made for a paired Bluetooth Classic device (SPP).
    BluetoothClassic,
    /// A Bluetooth LE UART. `id` is btleplug's name for the peripheral, which is stable on one computer.
    BluetoothLe {
        id: String,
        name: String,
        profile: Option<BleProfile>,
    },
    /// A built-in port, a virtual one, or one opened by its path.
    Other,
}

/// Something a session can connect to.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Port {
    /// `/dev/cu.usbmodem1101`, `/dev/ttyUSB0`, `COM3`; for Bluetooth LE, `ble:<id>`.
    pub path: String,
    pub kind: PortKind,
}

/// A GATT service that carries bytes: one characteristic to write to, one that notifies.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BleProfile {
    pub name: String,
    pub service: Uuid,
    /// The device receives on this one.
    pub write: Uuid,
    /// The device sends on this one.
    pub notify: Uuid,
}

mod chips;
mod scan;
mod watcher;

pub use scan::available_ports;
pub use watcher::{PortChange, PortWatcher};

impl Port {
    /// The port at a path the user typed. A bare name means a device: `ttys004` is `/dev/ttys004`, `com12` is
    /// `COM12`. Nothing checks that the port exists, and a listed port is better found with [`Port::resolve`].
    pub fn from_path(typed: &str) -> Port {
        Port { path: full_path(typed.trim()), kind: PortKind::Other }
    }

    /// The listed port a typed path means, with its USB details, or the bare path when it is not listed
    /// (a pseudo-terminal, for example). Reads symbolic links, so `/dev/serial/by-id/…` finds its device.
    pub fn resolve(typed: &str, listed: &[Port]) -> Port {
        let port = Port::from_path(typed);
        let callout = format!("/dev/cu.{}", typed.trim());
        let find = |path: &str| listed.iter().find(|known| known.path == path);
        find(&port.path).or_else(|| find(&callout)).or_else(|| find(&link_target(&port.path)?)).cloned().unwrap_or(port)
    }

    /// A Bluetooth LE UART. `profile` is `None` to find out on connecting which service the device has.
    pub fn bluetooth_le(id: &str, name: &str, profile: Option<BleProfile>) -> Port {
        Port {
            path: format!("ble:{id}"),
            kind: PortKind::BluetoothLe { id: id.to_owned(), name: name.to_owned(), profile },
        }
    }

    /// The key a device's settings are filed under. It follows a USB device with a serial number to any
    /// socket, as `vid:pid:serial`. A USB device without one is known by the socket it is in, as
    /// `vid:pid@location`. Both are followed by `:interface` where that is known, and by `.port` for the second
    /// and later ports of one interface. Anything else is known by its path.
    pub fn identity(&self) -> String {
        let (Some(mut key), Some(usb)) = (self.usb_key(), self.usb()) else { return self.path.clone() };
        let port_number = usb.port_number.filter(|&number| number > 0);
        if usb.interface.is_some() || port_number.is_some() {
            key.push_str(&format!(":{}", usb.interface.unwrap_or(0)));
        }
        if let Some(number) = port_number {
            key.push_str(&format!(".{number}"));
        }
        key
    }

    /// The same for all the ports of one physical device, and different for every other device. The ports of a USB
    /// device with neither a serial number nor a known socket are each taken for a device of their own.
    pub fn device_key(&self) -> String {
        self.usb_key().unwrap_or_else(|| self.path.clone())
    }

    /// What to call the port in a list: the product's name where there is one, otherwise the device's name.
    pub fn display_name(&self) -> String {
        match &self.kind {
            PortKind::Usb(UsbInfo { product: Some(product), .. }) if !product.trim().is_empty() => {
                product.trim().to_owned()
            }
            PortKind::BluetoothLe { name, .. } if name.trim().is_empty() => "Bluetooth LE device".to_owned(),
            PortKind::BluetoothLe { name, .. } => name.trim().to_owned(),
            _ => {
                let name = self.path.rsplit('/').next().unwrap_or(&self.path);
                name.strip_prefix("cu.").unwrap_or(name).to_owned()
            }
        }
    }

    /// The path without `/dev/`: `cu.usbmodem1101`, `ttyUSB0`, `COM3`.
    pub fn short_path(&self) -> &str {
        self.path.strip_prefix("/dev/").unwrap_or(&self.path)
    }

    /// The USB chip or debug probe the port belongs to, or the kind of Bluetooth link. `None` when not known.
    pub fn chip_family(&self) -> Option<&str> {
        match &self.kind {
            PortKind::Usb(usb) => chips::family(usb.vendor_id, usb.product_id),
            PortKind::BluetoothClassic => Some("Bluetooth Serial (SPP)"),
            PortKind::BluetoothLe { profile: Some(profile), .. } => Some(&profile.name),
            PortKind::BluetoothLe { profile: None, .. } => Some("Bluetooth LE UART"),
            PortKind::Other => None,
        }
    }

    /// Vendor and product number as "0403:6001". `None` for a port that is not on USB.
    pub fn usb_id(&self) -> Option<String> {
        self.usb().map(|usb| format!("{:04X}:{:04X}", usb.vendor_id, usb.product_id))
    }

    pub fn usb(&self) -> Option<&UsbInfo> {
        match &self.kind {
            PortKind::Usb(usb) => Some(usb),
            _ => None,
        }
    }

    pub fn is_bluetooth_le(&self) -> bool {
        matches!(self.kind, PortKind::BluetoothLe { .. })
    }

    /// Whether this is a port macOS keeps for itself, which hardly anyone wants to open.
    pub fn is_system_port(&self) -> bool {
        let name = self.short_path();
        name == "cu.Bluetooth-Incoming-Port" || name == "cu.debug-console" || name.starts_with("cu.wlan-debug")
    }

    /// Whether this is a pseudo-terminal known only by its number. The system gives the number of a closed one to
    /// the next program that asks, so the same path coming back does not mean the same device did. A symbolic
    /// link to a pseudo-terminal is a stable name and does not count.
    pub fn numbered_pty(&self) -> bool {
        let number = self.path.strip_prefix("/dev/ttys").or_else(|| self.path.strip_prefix("/dev/pts/"));
        number.is_some_and(|number| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()))
    }

    /// Whether something is at the path now. For ports opened by path, which no [`PortWatcher`] lists.
    /// Always false for Bluetooth LE.
    pub fn is_present(&self) -> bool {
        !self.is_bluetooth_le() && scan::path_exists(&self.path)
    }

    /// What tells a USB device from all others: its serial number, or else its socket.
    fn usb_key(&self) -> Option<String> {
        let usb = self.usb()?;
        usb.serial_key().filter(|_| !usb.serial_is_shared).or_else(|| {
            let location = usb.location.as_deref()?;
            Some(format!("{:04x}:{:04x}@{location}", usb.vendor_id, usb.product_id))
        })
    }
}

impl UsbInfo {
    /// `vid:pid:serial`, for devices that have a serial number.
    fn serial_key(&self) -> Option<String> {
        let serial = self.serial_number.as_deref().map(str::trim).filter(|serial| !serial.is_empty())?;
        Some(format!("{:04x}:{:04x}:{serial}", self.vendor_id, self.product_id))
    }
}

/// What the symbolic links in a path lead to.
#[cfg(unix)]
fn link_target(path: &str) -> Option<String> {
    std::fs::canonicalize(path).ok()?.into_os_string().into_string().ok()
}

/// Ports have no links here, and following a path would open it: for a serial port that keeps others out for a
/// moment and can reset the board.
#[cfg(windows)]
fn link_target(_: &str) -> Option<String> {
    None
}

#[cfg(unix)]
fn full_path(typed: &str) -> String {
    if let Some(rest) = typed.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return home.join(rest).to_string_lossy().into_owned();
    }
    let path = if typed.contains('/') { typed.to_owned() } else { format!("/dev/{typed}") };
    // The dial-in twin of a macOS port is the same device, listed under its callout name.
    match path.strip_prefix("/dev/tty.") {
        Some(name) if cfg!(target_os = "macos") => format!("/dev/cu.{name}"),
        _ => path,
    }
}

#[cfg(windows)]
fn full_path(typed: &str) -> String {
    let name = typed.strip_prefix(r"\\.\").unwrap_or(typed);
    let upper = name.to_ascii_uppercase();
    match upper.strip_prefix("COM") {
        Some(number) if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) => upper,
        _ => name.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usb(path: &str, serial: Option<&str>, interface: Option<u8>) -> Port {
        let info = UsbInfo {
            vendor_id: 0x1366,
            product_id: 0x1068,
            serial_number: serial.map(str::to_owned),
            product: Some("J-Link".to_owned()),
            interface,
            ..UsbInfo::default()
        };
        Port { path: path.to_owned(), kind: PortKind::Usb(info) }
    }

    fn with(mut port: Port, change: impl FnOnce(&mut UsbInfo)) -> Port {
        if let PortKind::Usb(usb) = &mut port.kind {
            change(usb);
        }
        port
    }

    #[test]
    fn a_usb_device_is_known_by_its_serial_number_and_interface() {
        assert_eq!(usb("/dev/ttyACM0", Some("000123"), Some(2)).identity(), "1366:1068:000123:2");
        assert_eq!(usb("/dev/ttyACM0", Some("000123"), None).identity(), "1366:1068:000123");
        assert_eq!(usb("/dev/ttyACM0", None, Some(2)).identity(), "/dev/ttyACM0");
        assert_eq!(usb("/dev/ttyACM0", Some(" "), Some(2)).identity(), "/dev/ttyACM0");
    }

    #[test]
    fn a_usb_device_without_a_usable_serial_number_is_known_by_its_socket() {
        let at =
            |path: &str, location: &str| with(usb(path, None, Some(0)), |usb| usb.location = Some(location.into()));
        assert_eq!(at("/dev/ttyUSB0", "1-1.2").identity(), "1366:1068@1-1.2:0");
        assert_eq!(at("/dev/ttyUSB0", "1-1.2").identity(), at("/dev/ttyUSB1", "1-1.2").identity());
        assert_ne!(at("/dev/ttyUSB0", "1-1.2").identity(), at("/dev/ttyUSB0", "1-1.3").identity());

        let mut port = with(usb("/dev/ttyUSB0", Some("0001"), None), |usb| usb.location = Some("1-4".into()));
        assert_eq!(port.identity(), "1366:1068:0001");
        port = with(port, |usb| usb.serial_is_shared = true);
        assert_eq!((port.identity().as_str(), port.device_key().as_str()), ("1366:1068@1-4", "1366:1068@1-4"));
        port = with(port, |usb| usb.location = None);
        assert_eq!((port.identity().as_str(), port.device_key().as_str()), ("/dev/ttyUSB0", "/dev/ttyUSB0"));
    }

    #[test]
    fn several_ports_on_one_interface_are_one_device_with_different_ports() {
        let port = |number| with(usb("/dev/ttyUSB0", Some("TB1"), Some(0)), |usb| usb.port_number = Some(number));
        assert_eq!(port(0).identity(), "1366:1068:TB1:0", "as for a device that has only one");
        assert_eq!(port(3).identity(), "1366:1068:TB1:0.3");
        assert_eq!(port(0).device_key(), port(3).device_key());
    }

    #[test]
    fn a_bluetooth_le_device_is_known_by_its_id() {
        let port = Port::bluetooth_le("AB-12", "", None);
        assert_eq!(port.identity(), "ble:AB-12");
        assert_eq!(port.device_key(), "ble:AB-12");
        assert_eq!(port.display_name(), "Bluetooth LE device");
        assert_eq!(port.chip_family(), Some("Bluetooth LE UART"));
        assert!(!port.is_present());
    }

    #[test]
    fn ports_of_one_device_are_grouped() {
        let key = |path, serial, interface| usb(path, serial, interface).device_key();
        assert_eq!(key("/dev/ttyACM0", Some("1"), Some(0)), key("/dev/ttyACM1", Some("1"), Some(2)));
        assert_ne!(key("/dev/ttyACM0", Some("1"), Some(0)), key("/dev/ttyACM1", Some("2"), Some(0)));
        assert_ne!(key("/dev/ttyUSB0", None, Some(0)), key("/dev/ttyUSB1", None, Some(1)));

        let key = |path, location: &str, interface| {
            with(usb(path, None, interface), |usb| usb.location = Some(location.to_owned())).device_key()
        };
        assert_eq!(key("/dev/ttyUSB0", "1-1", Some(0)), key("/dev/ttyUSB1", "1-1", Some(1)));
        assert_ne!(key("/dev/ttyUSB0", "1-1", Some(0)), key("/dev/ttyUSB1", "1-2", Some(0)));
    }

    #[test]
    fn names_are_short_and_readable() {
        assert_eq!(usb("/dev/ttyACM0", None, None).display_name(), "J-Link");
        let port = Port { path: "/dev/cu.HC-05".to_owned(), kind: PortKind::BluetoothClassic };
        assert_eq!(port.display_name(), "HC-05");
        assert_eq!(port.short_path(), "cu.HC-05");
        let port = Port { path: "/tmp/vserial".to_owned(), kind: PortKind::Other };
        assert_eq!(port.display_name(), "vserial");
        assert_eq!(port.short_path(), "/tmp/vserial");
    }

    #[test]
    fn chips_are_named_by_vendor_and_product() {
        let mut port = usb("/dev/ttyUSB0", None, None);
        assert_eq!(port.chip_family(), Some("SEGGER J-Link VCOM"));
        assert_eq!(port.usb_id().as_deref(), Some("1366:1068"));
        port.kind = PortKind::Usb(UsbInfo { vendor_id: 0x10C4, product_id: 0xEA70, ..UsbInfo::default() });
        assert_eq!(port.chip_family(), Some("Silicon Labs CP2105"));
        port.kind = PortKind::Usb(UsbInfo { vendor_id: 0x10C4, product_id: 0x0001, ..UsbInfo::default() });
        assert_eq!(port.chip_family(), Some("Silicon Labs"));
        port.kind = PortKind::Usb(UsbInfo::default());
        assert_eq!(port.chip_family(), None);
        assert_eq!(Port { kind: PortKind::Other, ..port }.usb_id(), None);
    }

    #[test]
    fn only_a_pty_with_a_number_for_a_name_may_come_back_as_something_else() {
        let numbered = |path: &str| Port { path: path.to_owned(), kind: PortKind::Other }.numbered_pty();
        assert!(numbered("/dev/ttys004"));
        assert!(numbered("/dev/pts/12"));
        assert!(!numbered("/dev/pts/ptmx"));
        assert!(!numbered("/dev/ttys"));
        assert!(!numbered("/dev/ttyS4"));
        assert!(!numbered("/tmp/ttys004"));
    }

    #[test]
    fn macos_internal_ports_are_system_ports() {
        let system = |path: &str| Port { path: path.to_owned(), kind: PortKind::Other }.is_system_port();
        assert!(system("/dev/cu.Bluetooth-Incoming-Port"));
        assert!(system("/dev/cu.debug-console"));
        assert!(system("/dev/cu.wlan-debug-2"));
        assert!(!system("/dev/cu.usbmodem1101"));
    }

    #[cfg(unix)]
    #[test]
    fn typed_names_become_device_paths() {
        assert_eq!(Port::from_path(" ttys004 ").path, "/dev/ttys004");
        assert_eq!(Port::from_path("/tmp/link").path, "/tmp/link");
        assert!(!Port::from_path("~/link").path.starts_with('~'));
        let twin = Port::from_path("/dev/tty.usbmodem1101").path;
        assert_eq!(twin, if cfg!(target_os = "macos") { "/dev/cu.usbmodem1101" } else { "/dev/tty.usbmodem1101" });
    }

    #[cfg(windows)]
    #[test]
    fn typed_names_become_device_paths() {
        assert_eq!(Port::from_path("com12").path, "COM12");
        assert_eq!(Port::from_path(r"\\.\COM12").path, "COM12");
        assert_eq!(Port::from_path("CNCA0").path, "CNCA0");
    }

    #[cfg(unix)]
    #[test]
    fn a_typed_path_finds_the_listed_port() {
        let dir = tempfile::tempdir().unwrap();
        let device = dir.path().canonicalize().unwrap().join("ttyACM0");
        std::fs::write(&device, "").unwrap();
        let link = dir.path().join("by-id");
        std::os::unix::fs::symlink(&device, &link).unwrap();

        let listed = [usb(device.to_str().unwrap(), Some("1"), None), usb("/dev/cu.usbmodem1101", Some("2"), None)];
        assert_eq!(Port::resolve(link.to_str().unwrap(), &listed), listed[0]);
        assert_eq!(Port::resolve("usbmodem1101", &listed), listed[1]);
        assert_eq!(Port::resolve("/dev/ttys999", &listed).kind, PortKind::Other);
    }
}
