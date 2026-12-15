//! Which serial ports the computer has now.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::io;
use std::iter::Peekable;
use std::str::Bytes;

use super::{Port, PortKind};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as system;

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(any(target_os = "linux", all(test, unix)))]
mod linux;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

/// The paths of the ports present, each with a number that changes when the port goes away and comes back.
/// Much cheaper to find out than the list of ports with their details.
pub(super) type Nodes = BTreeMap<String, u64>;

/// The serial ports present, without Bluetooth LE: USB ones first by name, and the system's own ones last.
///
/// Blocks, typically for a few milliseconds. To follow changes, use a [`PortWatcher`](super::PortWatcher).
pub fn available_ports() -> io::Result<Vec<Port>> {
    let mut ports = system::list()?;
    ports.sort_by(|a, b| a.is_system_port().cmp(&b.is_system_port()).then_with(|| natural_order(&a.path, &b.path)));
    ports.dedup_by(|a, b| a.path == b.path);
    number_ports(&mut ports);
    Ok(ports)
}

/// Tells the ports of one USB interface apart by the order of their names, where the system does not number them.
fn number_ports(ports: &mut [Port]) {
    let mut next = HashMap::new();
    for port in ports {
        if let PortKind::Usb(usb) = &mut port.kind
            && let (Some(location), None) = (&usb.location, usb.port_number)
        {
            let number = next.entry((location.clone(), usb.interface)).or_insert(0_u8);
            usb.port_number = Some(*number);
            *number = number.saturating_add(1);
        }
    }
}

pub(super) fn nodes() -> io::Result<Nodes> {
    system::nodes()
}

#[cfg(unix)]
pub(super) fn path_exists(path: &str) -> bool {
    std::path::Path::new(path).exists()
}

#[cfg(windows)]
pub(super) fn path_exists(path: &str) -> bool {
    nodes().is_ok_and(|nodes| nodes.contains_key(path))
}

/// Compares names with the numbers in them as numbers, so that COM9 comes before COM10.
fn natural_order(a: &str, b: &str) -> Ordering {
    fn number(bytes: &mut Peekable<Bytes>) -> u64 {
        let mut value = 0_u64;
        while let Some(digit) = bytes.next_if(u8::is_ascii_digit) {
            value = value.saturating_mul(10).saturating_add(u64::from(digit - b'0'));
        }
        value
    }
    let (mut left, mut right) = (a.bytes().peekable(), b.bytes().peekable());
    loop {
        let order = match (left.peek(), right.peek()) {
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                number(&mut left).cmp(&number(&mut right))
            }
            (None, None) => return a.cmp(b),
            _ => left.next().cmp(&right.next()),
        };
        if order.is_ne() {
            return order;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::UsbInfo;

    #[test]
    fn numbers_in_names_are_ordered_by_value() {
        let mut names = ["COM10", "COM9", "ttyUSB2", "COM1", "ttyUSB10", "ttyUSB02", "ttyUSB"];
        names.sort_by(|a, b| natural_order(a, b));
        assert_eq!(names, ["COM1", "COM9", "COM10", "ttyUSB", "ttyUSB02", "ttyUSB2", "ttyUSB10"]);
    }

    #[test]
    fn ports_that_the_system_does_not_number_are_numbered_by_name() {
        let port = |path: &str, location: &str, interface| {
            let usb = UsbInfo { location: Some(location.to_owned()), interface: Some(interface), ..UsbInfo::default() };
            Port { path: path.to_owned(), kind: PortKind::Usb(usb) }
        };
        let mut ports = [port("A1", "1-1", 0), port("A2", "1-1", 0), port("B", "1-1", 1), port("C", "1-2", 0)];
        number_ports(&mut ports);
        let numbers = ports.each_ref().map(|port| port.usb().unwrap().port_number);
        assert_eq!(numbers, [Some(0), Some(1), Some(0), Some(0)]);
    }

    #[test]
    fn the_ports_of_this_computer_can_be_listed() {
        let ports = available_ports().unwrap();
        assert!(ports.iter().all(|port| !port.path.starts_with("/dev/tty.")), "dial-in twins are left out: {ports:?}");
        let nodes = nodes().unwrap();
        let unexpected: Vec<_> = ports.iter().filter(|port| !nodes.contains_key(&port.path)).collect();
        assert!(cfg!(windows) || unexpected.is_empty(), "listed, but would not be noticed: {unexpected:?}");
    }
}
