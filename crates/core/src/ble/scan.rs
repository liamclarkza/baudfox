//! Looking for devices.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures::future::select;
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use super::profiles::match_profile;
use super::{radio, runtime};
use crate::ports::BleProfile;

/// A device that was heard while scanning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Discovery {
    /// Identifies the device to [`connect`](super::connect), now and in later runs on this computer. A UUID on macOS, an
    /// address on Windows, the adapter and address on Linux; not useful on another computer.
    pub id: String,
    /// Empty for a device that does not say.
    pub name: String,
    /// Signal strength in dBm, if known. macOS leaves it unknown for devices that advertise nothing but a name.
    pub rssi: Option<i16>,
    /// The known UART service the device advertises. Many devices with one do not advertise it, so `None` does not
    /// mean that connecting is pointless.
    pub profile: Option<BleProfile>,
    /// Whether the device accepts connections, where the system says. None of them does at present.
    pub connectable: Option<bool>,
}

/// How a scan is doing. Displays as a sentence for the user, which says what to do about a problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanState {
    /// Waiting for the system, which on macOS may be asking the user for permission.
    Starting,
    Scanning,
    AdapterOff,
    NoAdapter,
    NotPermitted,
    /// Anything else, in words for the user.
    Failed(String),
}

impl fmt::Display for ScanState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Starting => "Starting Bluetooth…",
            Self::Scanning => "Scanning…",
            Self::AdapterOff => radio::ADAPTER_OFF,
            Self::NoAdapter => "This computer has no Bluetooth adapter. Plug one in to use Bluetooth LE devices.",
            Self::NotPermitted => radio::NOT_PERMITTED,
            Self::Failed(text) => text,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanUpdate {
    pub state: ScanState,
    /// Everything heard since the scan started: devices with a known UART first, then by signal strength.
    pub discoveries: Vec<Discovery>,
}

/// A running scan. Dropping it stops the scan.
pub struct Scanner {
    dropped: Arc<AtomicBool>,
    _stop: oneshot::Sender<()>,
}

impl Scanner {
    /// Starts scanning and returns at once. The first use on macOS makes the system ask the user for permission.
    ///
    /// `on_update` is called when something changed, at most four times a second, from a thread of the scan's
    /// own. Problems arrive as a state; the scan goes on trying and recovers when Bluetooth is turned on. Once
    /// the scanner is dropped no call starts, though one may still be finishing.
    pub fn start(on_update: impl Fn(ScanUpdate) + Send + Sync + 'static) -> Self {
        Self::start_with(radio::Radio::default(), radio::SCAN_INTERVAL, on_update)
    }

    fn start_with(
        ears: impl Ears + 'static,
        interval: Duration,
        on_update: impl Fn(ScanUpdate) + Send + Sync + 'static,
    ) -> Self {
        let dropped = Arc::new(AtomicBool::new(false));
        let (stop, stopped) = oneshot::channel();
        let publish = {
            let dropped = dropped.clone();
            Arc::new(move |update| {
                if !dropped.load(Ordering::Acquire) {
                    on_update(update);
                }
            })
        };
        let fail = |text: String| ScanUpdate { state: ScanState::Failed(text), discoveries: Vec::new() };
        let on_thread = publish.clone();
        let thread = std::thread::Builder::new().name("bluetooth-scan".into()).spawn(move || {
            let runtime = match runtime() {
                Ok(runtime) => runtime,
                Err(error) => return on_thread(fail(error.to_string())),
            };
            let scan = || runtime.block_on(scan(ears, interval, stopped, &*on_thread));
            if catch_unwind(AssertUnwindSafe(scan)).is_err() {
                on_thread(fail("The scan stopped unexpectedly. Start it again.".into()));
            }
        });
        if let Err(error) = thread {
            publish(fail(format!("The scan could not be started: {error}.")));
        }
        Self { dropped, _stop: stop }
    }
}

impl Drop for Scanner {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::Release);
    }
}

/// An adapter, as far as scanning needs one.
pub(super) trait Ears: Send {
    /// `Err` says why scanning is not possible now. Called again and again, so it notices changes.
    fn ready(&mut self) -> impl Future<Output = Result<(), ScanState>> + Send;
    fn start(&mut self) -> impl Future<Output = Result<(), ScanState>> + Send;
    fn stop(&mut self) -> impl Future<Output = ()> + Send;
    fn heard(&mut self) -> impl Future<Output = Vec<Sighting>> + Send;
}

/// What is known about a device at one moment.
#[derive(Clone, Debug, Default)]
pub(super) struct Sighting {
    pub id: String,
    pub name: Option<String>,
    pub rssi: Option<i16>,
    pub services: Vec<Uuid>,
}

async fn scan(
    mut ears: impl Ears,
    interval: Duration,
    stopped: oneshot::Receiver<()>,
    publish: &(dyn Fn(ScanUpdate) + Send + Sync),
) {
    let _ = select(pin!(listen(&mut ears, interval, publish)), stopped).await;
    let _ = timeout(Duration::from_secs(2), ears.stop()).await;
}

async fn listen(ears: &mut impl Ears, interval: Duration, publish: &(dyn Fn(ScanUpdate) + Send + Sync)) {
    let mut devices = Devices::default();
    let mut latest = ScanUpdate { state: ScanState::Starting, discoveries: Vec::new() };
    publish(latest.clone());
    let mut scanning = false;
    loop {
        let mut status = ears.ready().await;
        if status.is_ok() && !scanning {
            status = ears.start().await;
        }
        scanning = status.is_ok();
        if scanning {
            devices.add(ears.heard().await);
        }
        let state = status.err().unwrap_or(ScanState::Scanning);
        let update = ScanUpdate { state, discoveries: devices.list() };
        if update != latest {
            publish(update.clone());
            latest = update;
        }
        sleep(interval).await;
    }
}

#[derive(Default)]
struct Devices(BTreeMap<String, Sighting>);

impl Devices {
    /// An advertisement seldom carries everything, so what one leaves out is kept from before.
    fn add(&mut self, sightings: Vec<Sighting>) {
        for new in sightings {
            let device = self.0.entry(new.id.clone()).or_insert_with(|| Sighting { id: new.id, ..Default::default() });
            if let Some(name) = new.name.as_deref().map(tidy).filter(|name| !name.is_empty()) {
                device.name = Some(name);
            }
            // 127 is how Bluetooth says that the strength could not be measured.
            device.rssi = new.rssi.filter(|rssi| *rssi != 127).or(device.rssi);
            for service in new.services {
                if !device.services.contains(&service) {
                    device.services.push(service);
                }
            }
        }
    }

    fn list(&self) -> Vec<Discovery> {
        let mut list: Vec<_> = self
            .0
            .values()
            .map(|device| Discovery {
                id: device.id.clone(),
                name: device.name.clone().unwrap_or_default(),
                rssi: device.rssi,
                profile: match_profile(&device.services),
                connectable: None,
            })
            .collect();
        list.sort_by_key(|device| (device.profile.is_none(), -device.rssi.map_or(i32::MIN + 1, i32::from)));
        list
    }
}

/// A name as it can be shown: devices pad theirs with zeros and spaces.
fn tidy(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).collect::<String>().trim().to_owned()
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, mpsc};
    use std::thread;

    use super::super::profiles::{hm10, nordic_uart};
    use super::*;

    fn sighting(id: &str, name: Option<&str>, rssi: Option<i16>, services: &[Uuid]) -> Sighting {
        Sighting { id: id.into(), name: name.map(Into::into), rssi, services: services.into() }
    }

    #[test]
    fn known_uarts_come_first_then_the_strongest() {
        let mut devices = Devices::default();
        devices.add(vec![
            sighting("silent", None, None, &[]),
            sighting("far", None, Some(-90), &[]),
            sighting("near", None, Some(-40), &[]),
            sighting("uart", None, Some(-95), &[hm10().service]),
        ]);
        let ids: Vec<_> = devices.list().into_iter().map(|device| device.id).collect();
        assert_eq!(ids, ["uart", "near", "far", "silent"]);
    }

    #[test]
    fn what_an_advertisement_leaves_out_is_kept() {
        let mut devices = Devices::default();
        devices.add(vec![sighting("a", Some(" Probe\0\0"), Some(-50), &[])]);
        devices.add(vec![sighting("a", Some(""), Some(127), &[nordic_uart().service])]);
        devices.add(vec![sighting("a", None, None, &[])]);
        let expected = Discovery {
            id: "a".into(),
            name: "Probe".into(),
            rssi: Some(-50),
            profile: Some(nordic_uart()),
            connectable: None,
        };
        assert_eq!(devices.list(), [expected]);
    }

    #[derive(Default)]
    struct Adapter {
        problem: Option<ScanState>,
        heard: Vec<Sighting>,
        starts: usize,
        stops: usize,
        /// Called while the adapter is asked what it heard.
        while_listening: Option<Box<dyn FnMut() + Send>>,
    }

    #[derive(Clone, Default)]
    struct FakeEars(Arc<Mutex<Adapter>>);

    impl Ears for FakeEars {
        async fn ready(&mut self) -> Result<(), ScanState> {
            self.0.lock().unwrap().problem.clone().map_or(Ok(()), Err)
        }
        async fn start(&mut self) -> Result<(), ScanState> {
            self.0.lock().unwrap().starts += 1;
            Ok(())
        }
        async fn stop(&mut self) {
            self.0.lock().unwrap().stops += 1;
        }
        async fn heard(&mut self) -> Vec<Sighting> {
            let mut adapter = self.0.lock().unwrap();
            if let Some(call) = &mut adapter.while_listening {
                call();
            }
            adapter.heard.clone()
        }
    }

    #[test]
    fn a_scan_reports_changes_only_and_resumes_when_bluetooth_comes_back() {
        const AGES: Duration = Duration::from_secs(20);
        let ears = FakeEars::default();
        ears.0.lock().unwrap().heard = vec![sighting("a", None, Some(-50), &[])];
        let (sender, updates) = mpsc::channel();
        let (stop, stopped) = oneshot::channel();
        let adapter = ears.clone();
        let sender = Mutex::new(sender);
        let scanning = thread::spawn(move || {
            let publish = move |update| sender.lock().unwrap().send(update).unwrap();
            runtime().unwrap().block_on(scan(adapter, Duration::from_millis(5), stopped, &publish));
        });
        let next = || updates.recv_timeout(AGES).unwrap();

        assert_eq!(next().state, ScanState::Starting);
        let update = next();
        assert_eq!((update.state, update.discoveries.len()), (ScanState::Scanning, 1));
        assert!(updates.recv_timeout(Duration::from_millis(200)).is_err(), "reported without a change");

        ears.0.lock().unwrap().problem = Some(ScanState::AdapterOff);
        let update = next();
        assert_eq!((update.state, update.discoveries.len()), (ScanState::AdapterOff, 1));
        ears.0.lock().unwrap().problem = None;
        assert_eq!(next().state, ScanState::Scanning);

        drop(stop);
        scanning.join().unwrap();
        let adapter = ears.0.lock().unwrap();
        assert_eq!((adapter.starts, adapter.stops), (2, 1));
    }

    #[test]
    fn nothing_is_reported_once_the_scanner_is_dropped() {
        const AGES: Duration = Duration::from_secs(20);
        let ears = FakeEars::default();
        let (listening, is_listening) = mpsc::channel();
        let (go_on, may_go_on) = mpsc::channel::<()>();
        {
            let mut adapter = ears.0.lock().unwrap();
            adapter.heard = vec![sighting("a", None, Some(-50), &[])];
            // Holds the scan up just before it has something to report.
            adapter.while_listening = Some(Box::new(move || {
                let _ = listening.send(());
                let _ = may_go_on.recv();
            }));
        }
        let (sender, updates) = mpsc::channel();
        let sender = Mutex::new(sender);
        let scanner = Scanner::start_with(ears.clone(), Duration::from_millis(5), move |update: ScanUpdate| {
            let _ = sender.lock().unwrap().send(update.state);
        });
        assert_eq!(updates.recv_timeout(AGES), Ok(ScanState::Starting));
        is_listening.recv_timeout(AGES).expect("the scan to start");
        drop(scanner);
        drop(go_on);
        // The scan ends, which lets go of the callback, without having called it again.
        assert_eq!(updates.recv_timeout(AGES), Err(mpsc::RecvTimeoutError::Disconnected));
        assert_eq!(ears.0.lock().unwrap().stops, 1);
    }
}
