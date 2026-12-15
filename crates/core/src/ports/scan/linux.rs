//! Linux: the list comes from `/sys/class/tty`, which needs no library and opens no port.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::Nodes;
use crate::ports::{Port, PortKind, UsbInfo};

/// How long a new device that cannot be opened is held back, in case the system is still working on it.
#[cfg(target_os = "linux")]
const PATIENCE: Duration = Duration::from_secs(2);

#[cfg(target_os = "linux")]
pub(super) fn nodes() -> io::Result<Nodes> {
    Tree::system().nodes()
}

#[cfg(target_os = "linux")]
pub(super) fn list() -> io::Result<Vec<Port>> {
    Tree::system().list()
}

/// Where the kernel describes its terminals, and where their devices are.
struct Tree {
    class: PathBuf,
    dev: PathBuf,
    /// Where udev keeps what it knows about each device it has finished with.
    udev: PathBuf,
    patience: Duration,
    may_open: fn(&Path) -> bool,
}

impl Tree {
    #[cfg(target_os = "linux")]
    fn system() -> Self {
        Self {
            class: "/sys/class/tty".into(),
            dev: "/dev".into(),
            udev: "/run/udev/data".into(),
            patience: PATIENCE,
            may_open,
        }
    }

    fn nodes(&self) -> io::Result<Nodes> {
        let mut nodes = Nodes::new();
        for entry in fs::read_dir(&self.class)?.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let path = self.dev.join(name);
            // The kernel can know a terminal that has no device here, in a container for example.
            if self.is_serial_port(name)
                && let Ok(device) = fs::metadata(&path)
                && self.is_settled(&path, &device)
            {
                nodes.insert(path.to_string_lossy().into_owned(), device.ino());
            }
        }
        Ok(nodes)
    }

    /// The kernel makes a device that only root may open. Who else may is up to udev, a moment later or, on a busy
    /// computer, a second later. Where udev does not run, or leaves it at that, time settles it.
    fn is_settled(&self, path: &Path, device: &fs::Metadata) -> bool {
        let nanoseconds = device.ctime_nsec().try_into().unwrap_or(0);
        let changed = Duration::new(device.ctime().try_into().unwrap_or(0), nanoseconds);
        // A time in the future means that the clock was set, which says nothing about the device.
        let is_new = SystemTime::now().duration_since(UNIX_EPOCH + changed).is_ok_and(|age| age < self.patience);
        let number = device.rdev() as libc::dev_t;
        let entry = || self.udev.join(format!("c{}:{}", libc::major(number), libc::minor(number)));
        !is_new || (self.may_open)(path) || entry().exists()
    }

    fn list(&self) -> io::Result<Vec<Port>> {
        let describe = |path: String| {
            let name = path.rsplit('/').next().unwrap_or_default();
            let kind = if name.starts_with("rfcomm") {
                PortKind::BluetoothClassic
            } else {
                self.usb_info(name).map_or(PortKind::Other, PortKind::Usb)
            };
            Port { path, kind }
        };
        Ok(self.nodes()?.into_keys().map(describe).collect())
    }

    fn is_serial_port(&self, name: &str) -> bool {
        // Bluetooth Classic, a null-modem emulator and the gadget side of a USB cable have no parent device.
        if ["rfcomm", "tnt", "ttyGS"].iter().any(|prefix| name.starts_with(prefix)) {
            return true;
        }
        // Virtual terminals are tty0, tty1, and so on. Other terminals without hardware have no parent device.
        let is_virtual = name.strip_prefix("tty").is_none_or(|rest| rest.starts_with(|c: char| c.is_ascii_digit()));
        !is_virtual && self.class.join(name).join("device").exists() && !self.is_empty_slot(name)
    }

    /// The 8250 driver makes a fixed number of ttyS devices, most with no chip behind them.
    fn is_empty_slot(&self, name: &str) -> bool {
        match fs::read_to_string(self.class.join(name).join("type")) {
            Ok(chip) => chip.trim() == "0",
            // Not a port of that kind.
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            // Older kernels let only root read it. Ports that the driver made up belong to its own placeholder.
            Err(_) => self.device(name).is_some_and(|path| path.to_string_lossy().contains("/platform/serial8250")),
        }
    }

    fn device(&self, name: &str) -> Option<PathBuf> {
        self.class.join(name).join("device").canonicalize().ok()
    }

    /// The port's device is inside its USB interface, which is inside the USB device. The search stops there:
    /// further up are the hubs, with numbers and names of their own.
    fn usb_info(&self, name: &str) -> Option<UsbInfo> {
        let device = self.device(name)?;
        let mut interface = None;
        for dir in device.ancestors() {
            interface = interface.or_else(|| u8::from_str_radix(&text(dir, "bInterfaceNumber")?, 16).ok());
            if let Some(vendor) = text(dir, "idVendor") {
                return Some(UsbInfo {
                    vendor_id: u16::from_str_radix(&vendor, 16).ok()?,
                    product_id: u16::from_str_radix(&text(dir, "idProduct")?, 16).ok()?,
                    serial_number: text(dir, "serial"),
                    manufacturer: text(dir, "manufacturer"),
                    product: text(dir, "product"),
                    interface,
                    port_number: text(&device, "port_number").and_then(|number| number.parse().ok()),
                    location: dir.file_name().map(|name| name.to_string_lossy().into_owned()),
                    serial_is_shared: false,
                });
            }
        }
        None
    }
}

#[cfg(target_os = "linux")]
fn may_open(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    // SAFETY: the path ends in a zero byte and outlives the call.
    unsafe { libc::access(path.as_ptr(), libc::R_OK | libc::W_OK) == 0 }
}

fn text(dir: &Path, file: &str) -> Option<String> {
    let bytes = fs::read(dir.join(file)).ok()?;
    let text = String::from_utf8_lossy(&bytes).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    /// A made-up `/sys` and `/dev` in a temporary directory.
    struct Computer {
        root: tempfile::TempDir,
        tree: Tree,
    }

    impl Computer {
        fn new() -> Self {
            let root = tempfile::tempdir().unwrap();
            let tree = Tree {
                class: root.path().join("class"),
                dev: root.path().join("dev"),
                udev: root.path().join("udev"),
                patience: Duration::from_secs(60),
                may_open: |_| true,
            };
            for dir in [&tree.class, &tree.dev, &tree.udev] {
                fs::create_dir_all(dir).unwrap();
            }
            Self { root, tree }
        }

        fn write(&self, dir: &str, files: &[(&str, &str)]) {
            let dir = self.root.path().join(dir);
            fs::create_dir_all(&dir).unwrap();
            for (name, text) in files {
                fs::write(dir.join(name), format!("{text}\n")).unwrap();
            }
        }

        fn add(&self, name: &str, device: Option<&str>) {
            self.write(&format!("class/{name}"), &[]);
            fs::write(self.tree.dev.join(name), "").unwrap();
            if let Some(device) = device {
                self.write(device, &[]);
                symlink(self.root.path().join(device), self.tree.class.join(name).join("device")).unwrap();
            }
        }

        fn names(&self) -> Vec<String> {
            let ports = self.tree.list().unwrap();
            ports.iter().map(|port| port.path.rsplit('/').next().unwrap().to_owned()).collect()
        }

        fn usb(&self, name: &str) -> Option<UsbInfo> {
            let ports = self.tree.list().unwrap();
            ports.iter().find(|port| port.path.ends_with(name)).and_then(Port::usb).cloned()
        }
    }

    #[test]
    fn terminals_without_hardware_are_left_out() {
        let computer = Computer::new();
        computer.add("tty", None);
        computer.add("tty1", None);
        computer.add("console", None);
        computer.add("ttyprintk", None);
        computer.add("ttyS0", Some("devices/pnp0/00:01"));
        computer.write("class/ttyS0", &[("type", "4")]);
        computer.add("ttyS1", Some("devices/platform/serial8250/serial8250:0/serial8250:0.1"));
        computer.write("class/ttyS1", &[("type", "0")]);
        computer.add("ttyAMA0", Some("devices/platform/axi/fe201000.serial"));
        computer.add("rfcomm0", None);
        assert_eq!(computer.names(), ["rfcomm0", "ttyAMA0", "ttyS0"]);
        assert_eq!(computer.tree.list().unwrap()[0].kind, PortKind::BluetoothClassic);
    }

    #[test]
    fn a_port_without_a_device_file_is_left_out() {
        let computer = Computer::new();
        computer.add("ttyUSB0", Some("devices/usb1/1-1/1-1:1.0/ttyUSB0"));
        fs::remove_file(computer.tree.dev.join("ttyUSB0")).unwrap();
        assert!(computer.names().is_empty());
    }

    #[test]
    fn a_new_device_is_held_back_until_it_is_known_who_may_open_it() {
        let mut computer = Computer::new();
        computer.tree.may_open = |_| false;
        computer.add("ttyUSB0", Some("devices/usb1/1-1/1-1:1.0/ttyUSB0"));
        assert!(computer.names().is_empty());

        // The made-up device is a plain file, which has no device number.
        let entry = computer.tree.udev.join("c0:0");
        fs::write(&entry, "").unwrap();
        assert_eq!(computer.names(), ["ttyUSB0"], "udev is done, so it stays forbidden and opening it says why");

        fs::remove_file(&entry).unwrap();
        computer.tree.patience = Duration::ZERO;
        assert_eq!(computer.names(), ["ttyUSB0"], "it is not held back for ever");
    }

    #[test]
    fn ports_on_the_same_interface_are_numbered() {
        let computer = Computer::new();
        computer.write("devices/usb1/1-2", &[("idVendor", "110a"), ("idProduct", "1410"), ("serial", "TB1")]);
        computer.write("devices/usb1/1-2/1-2:1.0", &[("bInterfaceNumber", "00")]);
        for number in ["0", "1", "2", "3"] {
            let device = format!("devices/usb1/1-2/1-2:1.0/ttyUSB{number}");
            computer.add(&format!("ttyUSB{number}"), Some(&device));
            computer.write(&device, &[("port_number", number)]);
        }
        let ports = computer.tree.list().unwrap();
        let identities: Vec<String> = ports.iter().map(Port::identity).collect();
        assert_eq!(identities, ["110a:1410:TB1:0", "110a:1410:TB1:0.1", "110a:1410:TB1:0.2", "110a:1410:TB1:0.3"]);
        assert!(ports.iter().all(|port| port.device_key() == "110a:1410:TB1"));
    }

    #[test]
    fn usb_details_come_from_the_device_and_not_from_the_hub_above_it() {
        let computer = Computer::new();
        let hub = [("idVendor", "05e3"), ("idProduct", "0610"), ("serial", "HUB"), ("product", "USB2.0 Hub")];
        computer.write("devices/usb1/1-1", &hub);
        computer.write("devices/usb1/1-1/1-1.2", &[("idVendor", "1a86"), ("idProduct", "7523"), ("product", "")]);
        computer.write("devices/usb1/1-1/1-1.2/1-1.2:1.0", &[("bInterfaceNumber", "00")]);
        computer.add("ttyUSB0", Some("devices/usb1/1-1/1-1.2/1-1.2:1.0/ttyUSB0"));

        let expected = UsbInfo {
            vendor_id: 0x1A86,
            product_id: 0x7523,
            interface: Some(0),
            location: Some("1-1.2".to_owned()),
            ..UsbInfo::default()
        };
        assert_eq!(computer.usb("ttyUSB0"), Some(expected));
    }

    #[test]
    fn each_port_of_a_debug_probe_has_its_interface() {
        let computer = Computer::new();
        let probe = [("idVendor", "1366"), ("idProduct", "1068"), ("serial", "000123"), ("manufacturer", "SEGGER")];
        computer.write("devices/usb1/1-3", &probe);
        for (name, interface) in [("ttyACM0", "00"), ("ttyACM1", "0a")] {
            computer.write(&format!("devices/usb1/1-3/{interface}"), &[("bInterfaceNumber", interface)]);
            computer.add(name, Some(&format!("devices/usb1/1-3/{interface}")));
        }
        let (first, second) = (computer.usb("ttyACM0").unwrap(), computer.usb("ttyACM1").unwrap());
        assert_eq!((first.interface, second.interface), (Some(0), Some(10)));
        assert_eq!(first.serial_number.as_deref(), Some("000123"));
        assert_eq!(second.manufacturer.as_deref(), Some("SEGGER"));
    }
}
