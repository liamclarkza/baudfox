//! Windows: the list and its USB details come from the Setup API, through the serialport crate.

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;

use serialport::{SerialPortType, UsbPortInfo};
use windows_registry::LOCAL_MACHINE;

use super::Nodes;
use crate::ports::{Port, PortKind, UsbInfo};

/// The kernel's names for the serial devices present, each with its COM port: `\Device\USBSER000` is `COM3`.
fn device_map() -> io::Result<Vec<(String, String)>> {
    // The key does not exist until the computer has had a serial port.
    let Ok(key) = LOCAL_MACHINE.open(r"HARDWARE\DEVICEMAP\SERIALCOMM") else { return Ok(Vec::new()) };
    let values = key.values().map_err(io::Error::other)?;
    Ok(values.filter_map(|(device, port)| Some((device, String::try_from(port).ok()?))).collect())
}

pub(super) fn nodes() -> io::Result<Nodes> {
    let number = |device: &str| {
        let mut hasher = DefaultHasher::new();
        device.hash(&mut hasher);
        hasher.finish()
    };
    Ok(device_map()?.into_iter().map(|(device, port)| (port, number(&device))).collect())
}

pub(super) fn list() -> io::Result<Vec<Port>> {
    let bluetooth: HashSet<String> =
        device_map()?.into_iter().filter(|(device, _)| is_bluetooth(device)).map(|(_, port)| port).collect();
    let found = serialport::available_ports()?;
    Ok(found
        .into_iter()
        .filter(|port| !port.port_name.is_empty())
        .map(|port| {
            let kind = match port.port_type {
                SerialPortType::UsbPort(usb) => PortKind::Usb(usb_info(usb, &port.port_name)),
                SerialPortType::BluetoothPort => PortKind::BluetoothClassic,
                _ if bluetooth.contains(&port.port_name) => PortKind::BluetoothClassic,
                _ => PortKind::Other,
            };
            Port { path: port.port_name, kind }
        })
        .collect())
}

/// The driver for paired Bluetooth devices names its ports `\Device\BthModem0` and so on.
fn is_bluetooth(device: &str) -> bool {
    device.to_ascii_lowercase().contains(r"\bthmodem")
}

fn usb_info(usb: UsbPortInfo, port_name: &str) -> UsbInfo {
    let (serial_number, channel) = serial_number(usb.vid, usb.serial_number.as_deref());
    // Windows adds the port to the device's name, as in "USB Serial Port (COM5)".
    let suffix = format!("({port_name})");
    UsbInfo {
        vendor_id: usb.vid,
        product_id: usb.pid,
        serial_number,
        manufacturer: usb.manufacturer,
        product: usb.product.map(|name| name.trim_end_matches(&suffix).trim().to_owned()).filter(|n| !n.is_empty()),
        interface: usb.interface.or(channel),
        // Not known behind FTDI's driver. The path does as well there: a COM number belongs to a socket.
        location: usb.location.map(|location| location.to_string()),
        ..UsbInfo::default()
    }
}

/// The device's own serial number, out of what Windows calls the device, and the channel of a multi-port FTDI chip.
fn serial_number(vendor_id: u16, instance: Option<&str>) -> (Option<String>, Option<u8>) {
    const FTDI: u16 = 0x0403;
    // For a device without a serial number Windows makes up a name such as 6&2C8F8A9&0&3, of which the serialport
    // crate returns the first part. It is the same for unrelated devices.
    let Some(serial) = instance.filter(|serial| serial.len() > 2) else { return (None, None) };
    // FTDI's driver adds the channel to the serial number, A to D, also for chips that have only one.
    if vendor_id == FTDI
        && let Some((number, channel)) = serial.split_at_checked(serial.len() - 1)
        && let channel @ b'A'..=b'D' = channel.as_bytes()[0]
    {
        return (Some(number.to_owned()), Some(channel - b'A'));
    }
    (Some(serial.to_owned()), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_made_up_by_windows_are_not_serial_numbers() {
        assert_eq!(serial_number(0x1A86, Some("5")), (None, None));
        assert_eq!(serial_number(0x1A86, None), (None, None));
        assert_eq!(serial_number(0xF055, Some("385435603432")), (Some("385435603432".to_owned()), None));
    }

    #[test]
    fn the_channels_of_an_ftdi_chip_share_its_serial_number() {
        assert_eq!(serial_number(0x0403, Some("A702TB52A")), (Some("A702TB52".to_owned()), Some(0)));
        assert_eq!(serial_number(0x0403, Some("A702TB52B")), (Some("A702TB52".to_owned()), Some(1)));
    }

    #[test]
    fn the_port_is_not_part_of_the_product_name() {
        let usb = UsbPortInfo {
            vid: 0x0403,
            pid: 0x6001,
            serial_number: None,
            manufacturer: Some("FTDI".to_owned()),
            product: Some("USB Serial Port (COM5)".to_owned()),
            interface: None,
            location: None,
        };
        assert_eq!(usb_info(usb, "COM5").product.as_deref(), Some("USB Serial Port"));
    }

    #[test]
    fn bluetooth_ports_are_told_by_their_driver() {
        assert!(is_bluetooth(r"\Device\BthModem0"));
        assert!(!is_bluetooth(r"\Device\USBSER000"));
    }
}
