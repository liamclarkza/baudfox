//! Notices ports being plugged in and unplugged.

use std::collections::{HashMap, HashSet};
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::scan::{self, Nodes};
use super::{Port, PortKind, available_ports};

/// How often to look. Looking costs reading one directory or registry key; the details are read only on a change.
const INTERVAL: Duration = Duration::from_millis(250);

/// The ports of one device appear one after the other.
const SETTLE: Duration = Duration::from_millis(100);

/// Some Windows drivers do not register their ports where the quick look would see them.
const FULL_SCAN_INTERVAL: Option<Duration> = if cfg!(windows) { Some(Duration::from_secs(5)) } else { None };

/// The ports after a change.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PortChange {
    /// All ports present.
    pub ports: Vec<Port>,
    /// Those that were not there before. A device that went away and came back between two looks, as a board does
    /// when it resets, is in both `added` and `removed`. Both are empty when only a port's details changed.
    pub added: Vec<Port>,
    pub removed: Vec<Port>,
}

/// Looks for ports on a thread of its own until dropped.
pub struct PortWatcher {
    shared: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    wake: Condvar,
}

#[derive(Default)]
struct State {
    ports: Vec<Port>,
    rescan: bool,
    stopped: bool,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Where the list comes from.
trait Source: Send {
    /// What can be found out cheaply. The list is read again when it differs from the last time.
    /// `None` to read the list every time.
    fn nodes(&mut self) -> Option<io::Result<Nodes>>;
    fn list(&mut self) -> io::Result<Vec<Port>>;
}

struct System;

impl Source for System {
    fn nodes(&mut self) -> Option<io::Result<Nodes>> {
        Some(scan::nodes())
    }

    fn list(&mut self) -> io::Result<Vec<Port>> {
        available_ports()
    }
}

struct Enumerator<F>(F);

impl<F: FnMut() -> io::Result<Vec<Port>> + Send> Source for Enumerator<F> {
    fn nodes(&mut self) -> Option<io::Result<Nodes>> {
        None
    }

    fn list(&mut self) -> io::Result<Vec<Port>> {
        (self.0)()
    }
}

impl PortWatcher {
    /// Watches this computer's serial ports. `on_change` is called from the watcher's thread: once at the start
    /// with every port in `added`, even if there are none or the system does not say, and then within about half a
    /// second of each change. On Linux a new port that this program may not open counts from when udev is done with
    /// it, or from two seconds after it appeared.
    pub fn new(on_change: impl FnMut(PortChange) + Send + 'static) -> io::Result<Self> {
        Self::start(System, on_change)
    }

    /// Watches the list that `enumerate` returns, which is asked for four times a second. For tests, and for
    /// running the app on made-up ports. After an error the last list stands, which is an empty one at the start.
    pub fn with_enumerator(
        enumerate: impl FnMut() -> io::Result<Vec<Port>> + Send + 'static,
        on_change: impl FnMut(PortChange) + Send + 'static,
    ) -> io::Result<Self> {
        Self::start(Enumerator(enumerate), on_change)
    }

    fn start(source: impl Source + 'static, on_change: impl FnMut(PortChange) + Send + 'static) -> io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let thread_shared = shared.clone();
        thread::Builder::new()
            .name("port watcher".to_owned())
            .spawn(move || watch(&thread_shared, source, on_change))?;
        Ok(Self { shared })
    }

    /// The ports as last seen. Empty until the first look is done. Returns at once.
    pub fn ports(&self) -> Vec<Port> {
        self.shared.lock().ports.clone()
    }

    /// Reads the list again now, whether or not anything seems to have changed. Returns at once.
    pub fn rescan(&self) {
        self.shared.lock().rescan = true;
        self.shared.wake.notify_all();
    }
}

impl Drop for PortWatcher {
    /// Returns at once. A call of `on_change` that is already running is not waited for.
    fn drop(&mut self) {
        self.shared.lock().stopped = true;
        self.shared.wake.notify_all();
    }
}

fn watch(shared: &Shared, mut source: impl Source, mut on_change: impl FnMut(PortChange)) {
    let mut ports = Vec::new();
    let mut nodes = Nodes::new();
    let mut last_scan: Option<Instant> = None;
    let mut reported = false;
    let mut failure = Failure::default();
    loop {
        let (rescan, stopped) = {
            let mut state = shared.lock();
            (std::mem::take(&mut state.rescan), state.stopped)
        };
        if stopped {
            return;
        }
        let due = last_scan.is_none_or(|at| FULL_SCAN_INTERVAL.is_some_and(|interval| at.elapsed() >= interval));
        let (mut found, error) = look(&mut source, &nodes, rescan || due, !reported);
        if let Some(error) = error.as_ref().filter(|error| failure.is_news(error)) {
            log::warn!("could not look for serial ports: {error}");
        }
        if found.is_some() {
            last_scan = Some(Instant::now());
        } else if !reported {
            // Someone is waiting for the first list.
            found = Some((Vec::new(), Nodes::new()));
        }
        if error.is_none() {
            failure = Failure::default();
        }
        if let Some((list, now)) = found {
            let replaced = nodes.iter().filter(|(path, id)| now.get(*path).is_some_and(|new| new != *id));
            let replaced: HashSet<&str> = replaced.map(|(path, _)| path.as_str()).collect();
            let change = compare(&ports, list, &replaced);
            let changed = !reported || change.ports != ports || !change.added.is_empty();
            nodes = now;
            reported = true;
            if changed {
                ports.clone_from(&change.ports);
                {
                    let mut state = shared.lock();
                    if state.stopped {
                        return;
                    }
                    state.ports.clone_from(&ports);
                }
                on_change(change);
            }
        }
        let state = shared.lock();
        let idle = |state: &mut State| !state.rescan && !state.stopped;
        drop(shared.wake.wait_timeout_while(state, INTERVAL, idle).unwrap_or_else(PoisonError::into_inner));
    }
}

/// Reads the list, if anything changed since `last` or if `scan` asks for it anyway. Also returns what went wrong,
/// which need not have kept the list from being read.
fn look(
    source: &mut impl Source,
    last: &Nodes,
    scan: bool,
    first: bool,
) -> (Option<(Vec<Port>, Nodes)>, Option<io::Error>) {
    let (mut nodes, error) = match source.nodes() {
        None => {
            return match source.list() {
                Ok(list) => (Some((list, Nodes::new())), None),
                Err(error) => (None, Some(error)),
            };
        }
        Some(Ok(nodes)) => (nodes, None),
        Some(Err(error)) => (last.clone(), Some(error)),
    };
    let changed = nodes != *last;
    if !changed && !scan {
        return (None, error);
    }
    if changed && !first {
        thread::sleep(SETTLE);
        match source.nodes() {
            None => (),
            Some(Ok(settled)) => nodes = settled,
            Some(Err(error)) => return (None, Some(error)),
        }
    }
    match source.list() {
        Ok(list) => (Some((list, nodes)), error),
        Err(failed) => (None, error.or(Some(failed))),
    }
}

/// The failure last written to the log, so that one that lasts is written once and not at every look.
#[derive(Default)]
struct Failure(Option<String>);

impl Failure {
    fn is_news(&mut self, error: &io::Error) -> bool {
        let text = Some(error.to_string());
        let is_news = self.0 != text;
        self.0 = text;
        is_news
    }
}

/// What changed from `old` to `new`. `replaced` are the paths that now belong to another device file than before.
fn compare(old: &[Port], mut new: Vec<Port>, replaced: &HashSet<&str>) -> PortChange {
    let stayed: HashMap<&str, &Port> = old
        .iter()
        .filter(|port| !replaced.contains(port.path.as_str()))
        .map(|port| (port.path.as_str(), port))
        .collect();
    tell_apart(&mut new, &stayed);

    let before: HashSet<(&str, String)> = stayed.values().map(|port| (port.path.as_str(), port.identity())).collect();
    let after: HashSet<(&str, String)> = new.iter().map(|port| (port.path.as_str(), port.identity())).collect();
    let added = new.iter().filter(|port| !before.contains(&(port.path.as_str(), port.identity()))).cloned().collect();
    let removed = old
        .iter()
        .filter(|port| replaced.contains(port.path.as_str()) || !after.contains(&(port.path.as_str(), port.identity())))
        .cloned()
        .collect();
    PortChange { added, removed, ports: new }
}

/// Cheap adapters often all have the same serial number, which then says nothing. Of several such devices, the one
/// that was there first is known by it. The others are known by their sockets for as long as they stay.
fn tell_apart(ports: &mut [Port], stayed: &HashMap<&str, &Port>) {
    // The sockets of the devices that did not get their serial number the last time.
    let without: HashSet<(String, &str)> = stayed
        .values()
        .filter_map(|port| port.usb().filter(|usb| usb.serial_is_shared))
        .filter_map(|usb| Some((usb.serial_key()?, usb.location.as_deref()?)))
        .collect();
    let mut owners: HashMap<String, Option<String>> = HashMap::new();
    let mut identities = HashSet::new();
    let (known, new): (Vec<&mut Port>, Vec<&mut Port>) =
        ports.iter_mut().partition(|port| stayed.contains_key(port.path.as_str()));
    for port in known.into_iter().chain(new) {
        let identity = port.identity();
        let PortKind::Usb(usb) = &mut port.kind else { continue };
        let Some(serial) = usb.serial_key() else { continue };
        let went_without = match usb.location.as_deref() {
            Some(location) => without.contains(&(serial.clone(), location)),
            None => stayed
                .get(port.path.as_str())
                .and_then(|old| old.usb())
                .is_some_and(|old| old.serial_is_shared && old.serial_key().as_ref() == Some(&serial)),
        };
        // Ports in one socket belong to one device. Where the socket is not known, a repeated identity tells.
        let is_taken = match (owners.get(&serial), &usb.location) {
            (Some(Some(owner)), Some(location)) => owner != location,
            (Some(_), _) => identities.contains(&identity),
            (None, _) => false,
        };
        if went_without || is_taken {
            usb.serial_is_shared = true;
        } else {
            owners.entry(serial).or_insert_with(|| usb.location.clone());
            identities.insert(identity);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};

    use super::*;
    use crate::ports::UsbInfo;

    const SOON: Duration = Duration::from_secs(5);

    fn usb(path: &str, serial: &str) -> Port {
        let info = UsbInfo {
            vendor_id: 0x10C4,
            product_id: 0xEA60,
            serial_number: Some(serial.to_owned()),
            ..UsbInfo::default()
        };
        Port { path: path.to_owned(), kind: PortKind::Usb(info) }
    }

    fn paths(ports: &[Port]) -> Vec<&str> {
        ports.iter().map(|port| port.path.as_str()).collect()
    }

    fn watch_made_up_ports(list: &Arc<Mutex<io::Result<Vec<Port>>>>) -> (PortWatcher, Receiver<PortChange>) {
        let (sender, changes) = channel();
        let list = list.clone();
        let enumerate = move || match &*list.lock().unwrap() {
            Ok(ports) => Ok(ports.clone()),
            Err(error) => Err(error.kind().into()),
        };
        let on_change = move |change| drop(sender.send(change));
        (PortWatcher::with_enumerator(enumerate, on_change).unwrap(), changes)
    }

    #[test]
    fn ports_coming_and_going_are_reported() {
        let list = Arc::new(Mutex::new(Ok(vec![usb("a", "1")])));
        let (watcher, changes) = watch_made_up_ports(&list);
        let start = changes.recv_timeout(SOON).unwrap();
        assert_eq!((paths(&start.added), paths(&start.removed)), (vec!["a"], vec![]));

        *list.lock().unwrap() = Ok(vec![usb("b", "2")]);
        let change = changes.recv_timeout(SOON).unwrap();
        assert_eq!((paths(&change.added), paths(&change.removed)), (vec!["b"], vec!["a"]));
        assert_eq!(watcher.ports(), change.ports);

        // Nothing changed, and then nothing could be found out: neither is a change.
        *list.lock().unwrap() = Err(io::ErrorKind::Other.into());
        assert!(changes.recv_timeout(Duration::from_millis(700)).is_err());
        assert_eq!(paths(&watcher.ports()), ["b"]);
    }

    #[test]
    fn the_first_look_is_reported_without_any_ports() {
        let (_watcher, changes) = watch_made_up_ports(&Arc::new(Mutex::new(Ok(vec![]))));
        assert_eq!(changes.recv_timeout(SOON), Ok(PortChange::default()));
    }

    #[test]
    fn the_first_look_is_reported_even_if_it_fails() {
        let list = Arc::new(Mutex::new(Err(io::ErrorKind::NotFound.into())));
        let (_watcher, changes) = watch_made_up_ports(&list);
        assert_eq!(changes.recv_timeout(SOON), Ok(PortChange::default()));
        assert!(changes.recv_timeout(Duration::from_millis(700)).is_err(), "it is reported once");

        *list.lock().unwrap() = Ok(vec![usb("a", "1")]);
        assert_eq!(paths(&changes.recv_timeout(SOON).unwrap().added), ["a"]);
    }

    #[test]
    fn a_failure_that_lasts_is_news_once() {
        let mut failure = Failure::default();
        let (missing, denied) = (io::ErrorKind::NotFound.into(), io::ErrorKind::PermissionDenied.into());
        let news = [&missing, &missing, &denied, &denied, &missing].map(|error| failure.is_news(error));
        assert_eq!(news, [true, false, true, false, true]);
    }

    #[test]
    fn nothing_is_reported_after_the_watcher_is_dropped() {
        let list = Arc::new(Mutex::new(Ok(vec![])));
        let (watcher, changes) = watch_made_up_ports(&list);
        changes.recv_timeout(SOON).unwrap();
        drop(watcher);
        *list.lock().unwrap() = Ok(vec![usb("a", "1")]);
        assert!(changes.recv_timeout(SOON).is_err_and(|error| error != std::sync::mpsc::RecvTimeoutError::Timeout));
    }

    #[test]
    fn this_computers_ports_are_reported_at_the_start() {
        let (sender, changes) = channel();
        let watcher = PortWatcher::new(move |change| drop(sender.send(change))).unwrap();
        let change: PortChange = changes.recv_timeout(SOON).unwrap();
        assert_eq!(change.ports, change.added);
        assert_eq!(watcher.ports(), change.ports);
    }

    /// Nodes and ports that change together, as the system's do.
    struct Scripted(Arc<Mutex<Nodes>>);

    impl Source for Scripted {
        fn nodes(&mut self) -> Option<io::Result<Nodes>> {
            Some(Ok(self.0.lock().unwrap().clone()))
        }

        fn list(&mut self) -> io::Result<Vec<Port>> {
            Ok(self.0.lock().unwrap().keys().map(|path| usb(path, "1")).collect())
        }
    }

    #[test]
    fn a_device_that_was_away_between_two_looks_is_removed_and_added() {
        let nodes = Arc::new(Mutex::new(Nodes::from([("a".to_owned(), 7)])));
        let (sender, changes) = channel();
        let _watcher = PortWatcher::start(Scripted(nodes.clone()), move |change| drop(sender.send(change))).unwrap();
        changes.recv_timeout(SOON).unwrap();
        nodes.lock().unwrap().insert("a".to_owned(), 8);
        let change = changes.recv_timeout(SOON).unwrap();
        assert_eq!((paths(&change.added), paths(&change.removed)), (vec!["a"], vec!["a"]));
    }

    #[test]
    fn another_device_at_the_same_path_is_removed_and_added() {
        let change = compare(&[usb("a", "1")], vec![usb("a", "2")], &HashSet::new());
        assert_eq!((change.added, change.removed), (vec![usb("a", "2")], vec![usb("a", "1")]));
    }

    #[test]
    fn devices_with_the_same_serial_number_keep_apart_while_they_stay() {
        let none = HashSet::new();
        let first = compare(&[], vec![usb("b", "0001")], &none).ports;
        assert_eq!(first[0].identity(), "10c4:ea60:0001");

        // The second one sorts before the first, which keeps its identity all the same.
        let both = compare(&first, vec![usb("a", "0001"), usb("b", "0001")], &none);
        assert_eq!(both.ports[0].identity(), "a");
        assert_eq!(both.ports[1].identity(), "10c4:ea60:0001");
        assert_eq!((paths(&both.added), paths(&both.removed)), (vec!["a"], vec![]));

        // With the first one gone, the second is not renamed under an open session.
        let second = compare(&both.ports, vec![usb("a", "0001")], &none);
        assert_eq!(second.ports[0].identity(), "a");
        assert_eq!((paths(&second.added), paths(&second.removed)), (vec![], vec!["b"]));
    }

    fn at(path: &str, location: &str, interface: u8) -> Port {
        let mut port = usb(path, "0001");
        if let PortKind::Usb(usb) = &mut port.kind {
            (usb.location, usb.interface) = (Some(location.to_owned()), Some(interface));
        }
        port
    }

    #[test]
    fn devices_with_the_same_serial_number_are_known_by_their_sockets() {
        let none = HashSet::new();
        let keys = |ports: &[Port]| ports.iter().map(Port::device_key).collect::<Vec<_>>();
        let first = compare(&[], vec![at("c", "1-1", 0)], &none).ports;

        // Each has two ports, and each device stays whole.
        let list = vec![at("a", "1-2", 0), at("b", "1-2", 1), at("c", "1-1", 0), at("d", "1-1", 1)];
        let both = compare(&first, list.clone(), &none);
        let (by_serial, by_socket) = ("10c4:ea60:0001", "10c4:ea60@1-2");
        assert_eq!(keys(&both.ports), [by_socket, by_socket, by_serial, by_serial]);
        assert_eq!((paths(&both.added), paths(&both.removed)), (vec!["a", "b", "d"], vec![]));
        assert_eq!(both.ports[0].usb().unwrap().serial_number.as_deref(), Some("0001"), "it can still be shown");
        assert_eq!(compare(&both.ports, list, &none), PortChange { ports: both.ports.clone(), ..Default::default() });

        // With the first one gone, a port of the second that comes later goes by the same name as the rest of it.
        let alone = compare(&both.ports, vec![at("a", "1-2", 0)], &none);
        let again = compare(&alone.ports, vec![at("a", "1-2", 0), at("b", "1-2", 1)], &none);
        assert_eq!(keys(&again.ports), [by_socket, by_socket]);
    }
}
