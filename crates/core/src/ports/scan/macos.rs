//! macOS: the list and its USB details come from the I/O registry, through the serialport crate.

use std::collections::HashSet;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::ptr;

use core_foundation::base::{CFType, TCFType, kCFAllocatorDefault};
use core_foundation::string::CFString;
use io_kit_sys::keys::kIOServicePlane;
use io_kit_sys::types::{io_iterator_t, io_object_t};
use io_kit_sys::{
    IOIteratorNext, IOObjectRelease, IORegistryEntryCreateCFProperty, IORegistryEntryGetParentEntry,
    IOServiceGetMatchingServices, IOServiceMatching, kIOMasterPortDefault,
};
use serialport::SerialPortType;

use super::Nodes;
use crate::ports::{Port, PortKind, UsbInfo};

/// Every port has two devices. `/dev/cu.*` is the one to open; opening its twin `/dev/tty.*` waits for a carrier.
const CALLOUT: &str = "cu.";

pub(super) fn nodes() -> io::Result<Nodes> {
    let mut nodes = Nodes::new();
    for entry in std::fs::read_dir("/dev")?.flatten() {
        if let Some(name) = entry.file_name().to_str().filter(|name| name.starts_with(CALLOUT))
            && let Ok(device) = entry.metadata()
        {
            nodes.insert(format!("/dev/{name}"), device.ino());
        }
    }
    Ok(nodes)
}

pub(super) fn list() -> io::Result<Vec<Port>> {
    let found = serialport::available_ports()?;
    let bluetooth = bluetooth_callouts();
    let callouts = found.into_iter().filter(|port| port.port_name.starts_with("/dev/cu."));
    Ok(callouts
        .map(|port| {
            let kind = match port.port_type {
                SerialPortType::UsbPort(usb) if usb.vid != 0 => PortKind::Usb(UsbInfo {
                    vendor_id: usb.vid,
                    product_id: usb.pid,
                    serial_number: usb.serial_number,
                    manufacturer: usb.manufacturer,
                    product: usb.product,
                    interface: usb.interface,
                    location: usb.location.map(|location| location.to_string()),
                    ..UsbInfo::default()
                }),
                SerialPortType::BluetoothPort => PortKind::BluetoothClassic,
                _ if bluetooth.contains(&port.port_name) => PortKind::BluetoothClassic,
                _ => PortKind::Other,
            };
            Port { path: port.port_name, kind }
        })
        .collect())
}

/// An entry of the I/O registry, released when dropped.
struct Entry(io_object_t);

impl Entry {
    fn parent(&self) -> Option<Entry> {
        let mut parent = 0;
        // SAFETY: the entry is valid for as long as `self`, and the parent returned is ours to release.
        let status = unsafe { IORegistryEntryGetParentEntry(self.0, kIOServicePlane, &mut parent) };
        (status == 0 && parent != 0).then_some(Entry(parent))
    }

    fn text(&self, property: &str) -> Option<String> {
        let key = CFString::new(property);
        // SAFETY: the entry and the key are valid, and a value returned is ours to release, which `CFType` does.
        let value = unsafe {
            let value = IORegistryEntryCreateCFProperty(self.0, key.as_concrete_TypeRef(), kCFAllocatorDefault, 0);
            if value.is_null() {
                return None;
            }
            CFType::wrap_under_create_rule(value)
        };
        value.downcast::<CFString>().map(|text| text.to_string())
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        // SAFETY: we own one reference to the entry.
        unsafe { IOObjectRelease(self.0) };
    }
}

/// The ports published by macOS's Bluetooth driver. The serialport crate looks for the name that the driver had
/// in earlier systems, and takes these for built-in ports.
fn bluetooth_callouts() -> HashSet<String> {
    let mut iterator: io_iterator_t = 0;
    // SAFETY: the matching dictionary is made here and handed over to the call, which releases it.
    let status = unsafe {
        let serial_ports = IOServiceMatching(c"IOSerialBSDClient".as_ptr());
        if serial_ports.is_null() {
            return HashSet::new();
        }
        IOServiceGetMatchingServices(kIOMasterPortDefault, serial_ports, ptr::from_mut(&mut iterator))
    };
    if status != 0 {
        return HashSet::new();
    }
    let iterator = Entry(iterator);
    // SAFETY: the iterator is valid until it is dropped, and each entry returned is ours to release.
    let services = std::iter::from_fn(|| match unsafe { IOIteratorNext(iterator.0) } {
        0 => None,
        service => Some(Entry(service)),
    });
    services.filter(has_bluetooth_driver).filter_map(|service| service.text("IOCalloutDevice")).collect()
}

fn has_bluetooth_driver(service: &Entry) -> bool {
    let mut ancestor = service.parent();
    for _ in 0..4 {
        let Some(entry) = ancestor else { return false };
        if entry.text("CFBundleIdentifier").is_some_and(|id| id.to_ascii_lowercase().contains("bluetooth")) {
            return true;
        }
        ancestor = entry.parent();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_incoming_bluetooth_port_is_a_bluetooth_port() {
        // Present on every Mac that has Bluetooth.
        for port in list().unwrap().iter().filter(|port| port.path.ends_with("Bluetooth-Incoming-Port")) {
            assert_eq!(port.kind, PortKind::BluetoothClassic);
        }
    }
}
