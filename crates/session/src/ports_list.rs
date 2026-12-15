//! The list of ports as the sidebar shows it: what is there, what is remembered, how it is grouped and what each is
//! called.

use baudfox_core::ports::Port;
use baudfox_core::store::RememberedBleDevice;

/// One port in the list.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub identity: String,
    pub port: Port,
    /// Whether the device is there. Always true for Bluetooth LE, where only connecting would tell.
    pub present: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupKind {
    /// One device with several ports.
    Device,
    Usb,
    Other,
    BluetoothLe,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub kind: GroupKind,
    pub title: String,
    pub detail: Option<String>,
    pub entries: Vec<Entry>,
}

/// All ports to list. `sessions` are the ports with a session and whether each is there; one that is not listed
/// otherwise, because its device is away or it was opened by its path, comes at the end.
pub fn entries<'a>(
    ports: &[Port],
    remembered: &[RememberedBleDevice],
    sessions: impl IntoIterator<Item = (&'a Port, bool)>,
    hide_system_ports: bool,
) -> Vec<Entry> {
    let sessions: Vec<_> = sessions.into_iter().map(|(port, present)| (port.identity(), port, present)).collect();
    let has_session = |identity: &str| sessions.iter().any(|(its, ..)| its == identity);
    let mut entries: Vec<_> = ports
        .iter()
        .map(|port| Entry { identity: port.identity(), port: port.clone(), present: true })
        .filter(|entry| !hide_system_ports || !entry.port.is_system_port() || has_session(&entry.identity))
        .collect();
    for device in remembered {
        let port = device.port();
        let identity = port.identity();
        // The session has found out more about it, such as the service it uses.
        let port = sessions.iter().find(|(its, ..)| *its == identity).map_or(port, |(_, port, _)| (*port).clone());
        entries.push(Entry { identity, port, present: true });
    }
    for (identity, port, present) in sessions {
        if !entries.iter().any(|entry| entry.identity == identity) {
            entries.push(Entry { identity, port: port.clone(), present: present || port.is_bluetooth_le() });
        }
    }
    entries
}

/// The entries as sections: each device with several ports, then the other USB adapters, other ports and Bluetooth LE.
pub fn groups(entries: &[Entry]) -> Vec<Group> {
    let mut devices: Vec<Group> = Vec::new();
    let mut rest =
        [(GroupKind::Usb, "USB Serial"), (GroupKind::Other, "Other Ports"), (GroupKind::BluetoothLe, "Bluetooth LE")]
            .map(|(kind, title)| Group { kind, title: title.into(), detail: None, entries: Vec::new() });
    let mut seen = Vec::new();
    for entry in entries {
        let port = &entry.port;
        let kind = match port.usb() {
            _ if port.is_bluetooth_le() => GroupKind::BluetoothLe,
            Some(_) => GroupKind::Usb,
            None => GroupKind::Other,
        };
        let key = port.device_key();
        if kind == GroupKind::Usb && entries.iter().filter(|other| other.port.device_key() == key).count() > 1 {
            if seen.contains(&key) {
                continue;
            }
            let mut members: Vec<_> = entries.iter().filter(|other| other.port.device_key() == key).cloned().collect();
            members.sort_by_key(|entry| interface_order(&entry.port));
            let serial = port.usb().and_then(|usb| usb.serial_number.as_ref()).map(|serial| format!("SN {serial}"));
            let details: Vec<_> = serial.into_iter().chain(port.chip_family().map(str::to_owned)).collect();
            devices.push(Group {
                kind: GroupKind::Device,
                title: port.display_name(),
                detail: (!details.is_empty()).then(|| details.join(" · ")),
                entries: members,
            });
            seen.push(key);
        } else if let Some(group) = rest.iter_mut().find(|group| group.kind == kind) {
            group.entries.push(entry.clone());
        }
    }
    devices.extend(rest.into_iter().filter(|group| !group.entries.is_empty()));
    devices
}

/// A port's name beside the others of its device: "Port 1", "Port 2" and so on, or the product's name if it is the
/// only one.
pub fn port_label(port: &Port, all: &[Port]) -> String {
    if let Some(number) = number_among_siblings(port, all) {
        return format!("Port {number}");
    }
    if port.usb().is_some() || port.is_bluetooth_le() {
        return port.display_name();
    }
    let path = port.short_path();
    // One that is not among the system's devices, such as a link that socat makes, goes by its file's name.
    let name = path.rsplit('/').next().filter(|name| path.starts_with('/') && !name.is_empty()).unwrap_or(path);
    name.strip_prefix("cu.").unwrap_or(name).to_owned()
}

/// What a port is called everywhere else: "J-Link Port 1", "FT232R USB UART".
pub fn auto_name(port: &Port, all: &[Port]) -> String {
    let label = port_label(port, all);
    if number_among_siblings(port, all).is_some() { format!("{} {label}", port.display_name()) } else { label }
}

fn number_among_siblings(port: &Port, all: &[Port]) -> Option<usize> {
    port.usb()?;
    let key = port.device_key();
    let mut siblings: Vec<_> = all.iter().filter(|other| other.device_key() == key).collect();
    siblings.sort_by_key(|port| interface_order(port));
    if siblings.len() < 2 {
        return None;
    }
    siblings.iter().position(|other| other.path == port.path).map(|place| place + 1)
}

fn interface_order(port: &Port) -> (u8, u8) {
    let usb = port.usb();
    (usb.and_then(|usb| usb.interface).unwrap_or(0), usb.and_then(|usb| usb.port_number).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use baudfox_core::ports::{PortKind, UsbInfo};

    use super::*;

    fn usb(path: &str, serial: &str, interface: Option<u8>) -> Port {
        let info = UsbInfo {
            vendor_id: 0x1366,
            product_id: 0x0105,
            serial_number: Some(serial.into()),
            product: Some("J-Link".into()),
            interface,
            ..UsbInfo::default()
        };
        Port { path: path.into(), kind: PortKind::Usb(info) }
    }

    #[test]
    fn a_device_with_several_ports_is_a_group_of_its_own() {
        let ports = [
            usb("/dev/ttyACM1", "1", Some(2)),
            usb("/dev/ttyACM0", "1", Some(0)),
            usb("/dev/ttyUSB0", "2", None),
            Port::from_path("/dev/ttyS0"),
        ];
        let remembered = [RememberedBleDevice { id: "aa".into(), name: "Sensor".into(), profile: None }];
        let groups = groups(&entries(&ports, &remembered, [], false));
        let shape: Vec<_> = groups
            .iter()
            .map(|group| (group.kind, group.entries.iter().map(|entry| entry.port.path.as_str()).collect::<Vec<_>>()))
            .collect();
        assert_eq!(
            shape,
            [
                (GroupKind::Device, vec!["/dev/ttyACM0", "/dev/ttyACM1"]),
                (GroupKind::Usb, vec!["/dev/ttyUSB0"]),
                (GroupKind::Other, vec!["/dev/ttyS0"]),
                (GroupKind::BluetoothLe, vec!["ble:aa"]),
            ]
        );
        assert!(groups[0].detail.as_ref().unwrap().starts_with("SN 1"));
        assert_eq!(port_label(&ports[0], &ports), "Port 2");
        assert_eq!(auto_name(&ports[1], &ports), "J-Link Port 1");
        assert_eq!(auto_name(&ports[2], &ports), "J-Link");
        assert_eq!(auto_name(&ports[3], &ports), "ttyS0");
        assert_eq!(auto_name(&Port::from_path("/tmp/board"), &ports), "board");
    }

    #[test]
    fn a_device_that_is_away_stays_while_it_has_a_session() {
        let away = usb("/dev/ttyUSB0", "2", None);
        let list = entries(&[], &[], [(&away, false)], false);
        assert_eq!(list.len(), 1);
        assert!(!list[0].present);
        // Once it is back it is there once.
        let list = entries(std::slice::from_ref(&away), &[], [(&away, true)], false);
        assert_eq!(list.len(), 1);
        assert!(list[0].present);
    }
}
