//! The real Bluetooth, through btleplug: CoreBluetooth on macOS, WinRT on Windows, BlueZ over D-Bus on Linux.
//!
//! Notifications arrive whole and in order on all three. That depends on the copy of btleplug in `vendor`, as the
//! published one drops some when many arrive at once.
//!
//! What they do with writes without response, which decides how [`link`](super::link) sends:
//!
//! - CoreBluetooth says when it can take one, and btleplug's write completes only then. The copy in `vendor` also asks
//!   from time to time, as CoreBluetooth sometimes forgets to say so.
//! - BlueZ takes any number at once and answers before sending them. None is lost, but unless one now and then asks
//!   for a response, a file would be "sent" long before the device has it, and could not be cancelled.
//! - WinRT completes a write once the system has it, and does not say how much it stores. Treated like BlueZ.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::Duration;

use btleplug::Error;
use btleplug::api::{
    Central, CentralEvent, CentralState, Characteristic, Manager as _, Peripheral as _, PeripheralProperties,
    ScanFilter, Service, WriteType,
};
use btleplug::platform::{Adapter, Manager, Peripheral};
use futures::StreamExt;
use futures::stream::BoxStream;
use tokio::sync::Mutex;
use tokio::time::{Instant, sleep};

use super::BleConnection;
use super::cancel::CancelToken;
use super::claims::Claims;
use super::link::{self, Limits, Link, LinkState, Seeker, WriteError, quoted, sentence};
use super::scan::{Ears, ScanState, Sighting};
use crate::ports::BleProfile;
use crate::transport::{EventSink, TransportError};

pub(super) const ADAPTER_OFF: &str = if cfg!(target_os = "macos") {
    "Bluetooth is turned off. Turn it on in System Settings › Bluetooth."
} else if cfg!(windows) {
    "Bluetooth is turned off. Turn it on in Settings › Bluetooth & devices."
} else {
    "Bluetooth is turned off. Turn it on in the system's Bluetooth settings, or with “bluetoothctl power on”; \
     if that fails, “rfkill unblock bluetooth” first."
};

pub(super) const NOT_PERMITTED: &str = if cfg!(target_os = "macos") {
    "Baudfox is not allowed to use Bluetooth. Allow it in System Settings › Privacy & Security › Bluetooth."
} else if cfg!(windows) {
    "Windows does not let Baudfox use Bluetooth. Check the app permissions in Settings › Privacy & security."
} else {
    "This user is not allowed to use Bluetooth. Adding it to the group “bluetooth” and logging in again usually helps."
};

/// Asking BlueZ costs a message for every device, the others answer from memory.
pub(super) const SCAN_INTERVAL: Duration = Duration::from_millis(if cfg!(target_os = "linux") { 1000 } else { 250 });

const LIMITS: Limits = Limits {
    search: Duration::from_secs(15),
    // BlueZ reads all services as part of connecting, which takes it long the first time.
    connect: Duration::from_secs(if cfg!(target_os = "linux") { 35 } else { 15 }),
    setup: Duration::from_secs(45),
    disconnect: Duration::from_secs(5),
    check: Duration::from_secs(1),
    acknowledge_every: if cfg!(target_os = "macos") { None } else { Some(16) },
    busy: Duration::from_secs(5),
    quiet: Duration::from_millis(50),
    last_words: Duration::from_millis(500),
    callback: Duration::from_millis(500),
};

pub(super) async fn connect(
    id: &str,
    name: &str,
    profile: Option<&BleProfile>,
    events: EventSink,
    cancel: &CancelToken,
) -> Result<BleConnection, TransportError> {
    static CLAIMS: LazyLock<Claims> = LazyLock::new(Claims::default);

    let claim = cancel.unless_cancelled(CLAIMS.claim(&address(id))).await?.map_err(|_| {
        let name = quoted(name);
        TransportError::Busy(format!("{name} is already connected in Baudfox. Disconnect it there first."))
    })?;
    let adapter = cancel.unless_cancelled(adapter_when_ready(id)).await??;
    let device = link::reach(&DeviceSeeker { adapter, id }, name, &LIMITS, cancel).await?;
    link::open(device, name, profile, events, LIMITS, claim, cancel).await
}

async fn adapter_when_ready(id: &str) -> Result<Adapter, TransportError> {
    /// Long enough for the user to answer a permission prompt.
    const PATIENCE: Duration = Duration::from_secs(30);

    let mut radio = Radio { preferred: adapter_in(id), ..Default::default() };
    let ready = async {
        loop {
            match radio.ready().await {
                Err(ScanState::Starting) => sleep(Duration::from_millis(200)).await,
                result => break result,
            }
        }
    };
    let problem = match tokio::time::timeout(PATIENCE, ready).await {
        Ok(Ok(())) => None,
        Ok(Err(problem)) => Some(problem),
        Err(_) => Some(ScanState::Failed("Bluetooth did not start in time. Try again.".into())),
    };
    match (problem, radio.adapter) {
        (None, Some(adapter)) => Ok(adapter),
        (Some(ScanState::NotPermitted), _) => Err(TransportError::PermissionDenied(NOT_PERMITTED.into())),
        (problem, _) => Err(TransportError::Other(problem.unwrap_or(ScanState::NoAdapter).to_string())),
    }
}

/// The computer's Bluetooth adapter, looked up when first needed and again after it went away.
#[derive(Default)]
pub(super) struct Radio {
    adapter: Option<Adapter>,
    /// The name of the adapter to use if it is there and on.
    preferred: Option<String>,
    /// Set while the adapter is neither on nor off.
    unclear: Option<Unclear>,
    scan: Scan,
}

struct Unclear {
    /// When the adapter was last looked up.
    looked_up: Instant,
    /// Whether it has been so for too long to be starting.
    stuck: bool,
}

impl Radio {
    async fn adapter(&mut self) -> Result<&Adapter, ScanState> {
        if self.adapter.is_none() {
            self.adapter = Some(find_adapter(self.preferred.as_deref()).await?);
        }
        self.adapter.as_ref().ok_or(ScanState::NoAdapter)
    }
}

impl Ears for Radio {
    async fn ready(&mut self) -> Result<(), ScanState> {
        const SETTLING: Duration = Duration::from_secs(3);

        match self.adapter().await?.adapter_state().await {
            Ok(CentralState::PoweredOn) => {
                self.unclear = None;
                Ok(())
            }
            Ok(CentralState::PoweredOff) => {
                self.unclear = None;
                // The adapter may have been unplugged, or another one plugged in. A Mac has just the one, which
                // reports being turned on, and looking it up again could make the system show an alert.
                if !cfg!(target_os = "macos") {
                    self.adapter = None;
                }
                Err(ScanState::AdapterOff)
            }
            Ok(CentralState::Unknown) | Err(_) => {
                let now = Instant::now();
                let unclear = self.unclear.get_or_insert(Unclear { looked_up: now, stuck: false });
                if now - unclear.looked_up >= SETTLING {
                    // On macOS this is also the state after the user said no, which only a fresh look tells apart.
                    *unclear = Unclear { looked_up: now, stuck: true };
                    self.adapter = None;
                    self.adapter().await?;
                }
                if !self.unclear.as_ref().is_some_and(|unclear| unclear.stuck) {
                    return Err(ScanState::Starting);
                }
                Err(ScanState::Failed(
                    "Bluetooth is not ready. Turn it off and on again; if that does not help, this computer may not \
                     support Bluetooth LE."
                        .into(),
                ))
            }
        }
    }

    async fn start(&mut self) -> Result<(), ScanState> {
        let adapter = self.adapter().await?.clone();
        self.scan.start(&adapter).await
    }

    async fn stop(&mut self) {
        self.scan.stop().await;
    }

    async fn heard(&mut self) -> Vec<Sighting> {
        let Some(adapter) = &self.adapter else { return Vec::new() };
        let mut heard = Vec::new();
        for peripheral in peripherals(adapter).await {
            if let Ok(Some(properties)) = peripheral.properties().await
                && is_advertising(&properties)
                && !is_classic(&properties)
            {
                heard.push(Sighting {
                    id: peripheral.id().to_string(),
                    name: name(&properties),
                    rssi: properties.rssi,
                    services: properties.services,
                });
            }
        }
        heard
    }
}

async fn peripherals(adapter: &Adapter) -> Vec<Peripheral> {
    adapter.peripherals().await.unwrap_or_else(|error| {
        log::debug!("listing the Bluetooth devices: {error}");
        Vec::new()
    })
}

/// BlueZ also lists every device it remembers. It knows a signal strength only for those heard in this scan.
fn is_advertising(properties: &PeripheralProperties) -> bool {
    !cfg!(target_os = "linux") || properties.rssi.is_some()
}

/// BlueZ also finds Bluetooth Classic devices: phones, headphones and the like.
fn is_classic(properties: &PeripheralProperties) -> bool {
    properties.class.is_some() && super::match_profile(&properties.services).is_none()
}

fn name(properties: &PeripheralProperties) -> Option<String> {
    let advertised = properties.advertisement_name.clone();
    // BlueZ makes up a local name from the address when there is none.
    if cfg!(target_os = "linux") { advertised } else { advertised.or_else(|| properties.local_name.clone()) }
}

async fn find_adapter(preferred: Option<&str>) -> Result<Adapter, ScanState> {
    let mut candidates = Vec::new();
    for adapter in adapters().await.map_err(|error| explain(&error))? {
        let on = matches!(adapter.adapter_state().await, Ok(CentralState::PoweredOn));
        candidates.push((Candidate { name: adapter_name(&adapter).await, on }, adapter));
    }
    let best = candidates.into_iter().min_by(|(a, _), (b, _)| a.compare(b, preferred));
    best.map(|(_, adapter)| adapter).ok_or(ScanState::NoAdapter)
}

struct Candidate {
    name: String,
    on: bool,
}

impl Candidate {
    /// The better one is less: one that is on, then the preferred one, then the first by name. BlueZ lists them in a
    /// different order each time, and a scan and the connection after it have to use the same one.
    fn compare(&self, other: &Self, preferred: Option<&str>) -> Ordering {
        let rank = |candidate: &Self| (!candidate.on, preferred != Some(&candidate.name), candidate.name.len());
        rank(self).cmp(&rank(other)).then_with(|| self.name.cmp(&other.name))
    }
}

/// `hci0` on Linux. Elsewhere all adapters have the same name.
async fn adapter_name(adapter: &Adapter) -> String {
    let info = adapter.adapter_info().await.unwrap_or_default();
    info.split(' ').next().unwrap_or_default().to_owned()
}

#[cfg(not(target_os = "linux"))]
async fn adapters() -> Result<Vec<Adapter>, Error> {
    Manager::new().await?.adapters().await
}

/// On Linux one connection to D-Bus serves everyone: `bluez-async` 0.9 never closes the ones it opens.
#[cfg(target_os = "linux")]
async fn adapters() -> Result<Vec<Adapter>, Error> {
    static SHARED: Mutex<Option<Manager>> = Mutex::const_new(None);

    let mut shared = SHARED.lock().await;
    let manager = match &*shared {
        Some(manager) => manager.clone(),
        None => shared.insert(Manager::new().await?).clone(),
    };
    let result = manager.adapters().await;
    if let Err(error) = &result
        && says(&details(error), &["DBus.Error.Disconnected", "DBus.Error.NoReply", "Failed to send"])
    {
        // D-Bus itself went away. The next attempt connects again.
        *shared = None;
    }
    result
}

/// A request to keep scanning. BlueZ counts everything here as one program, whose scan on an adapter ends for all when
/// one of them stops it, so it is stopped only after the last request for that adapter ended.
#[derive(Default)]
struct Scan {
    on: Option<(String, Adapter)>,
}

static SCANS: Mutex<Requests> = Mutex::const_new(Requests(BTreeMap::new()));

/// How many requests there are for each adapter.
struct Requests(BTreeMap<String, usize>);

impl Requests {
    fn add(&mut self, adapter: &str) {
        *self.0.entry(adapter.into()).or_default() += 1;
    }

    /// Returns whether it was the last one.
    fn remove(&mut self, adapter: &str) -> bool {
        match self.0.get_mut(adapter) {
            Some(count) if *count > 1 => {
                *count -= 1;
                false
            }
            _ => {
                self.0.remove(adapter);
                true
            }
        }
    }
}

impl Scan {
    async fn start(&mut self, adapter: &Adapter) -> Result<(), ScanState> {
        let name = adapter_name(adapter).await;
        if self.on.as_ref().is_some_and(|(on, _)| *on != name) {
            self.stop().await;
        }
        let mut scans = SCANS.lock().await;
        // Counted before asking: if this is abandoned half-way, the scan may start all the same and has to be stopped.
        if self.on.is_none() {
            scans.add(&name);
        }
        self.on = Some((name, adapter.clone()));
        // Also when others are scanning: theirs may have ended unnoticed, as when Bluetooth was turned off and on.
        match adapter.start_scan(ScanFilter::default()).await {
            Err(error) if !says(&details(&error), &["org.bluez.Error.InProgress"]) => Err(explain(&error)),
            _ => Ok(()),
        }
    }

    async fn stop(&mut self) {
        let mut scans = SCANS.lock().await;
        if let Some((name, adapter)) = self.on.take()
            && (scans.remove(&name) || !cfg!(target_os = "linux"))
            && let Err(error) = adapter.stop_scan().await
        {
            log::debug!("stopping the Bluetooth scan: {error}");
        }
    }
}

/// What an error that keeps Bluetooth from working means to the user.
fn explain(error: &Error) -> ScanState {
    match error {
        Error::PermissionDenied => ScanState::NotPermitted,
        Error::NoAdapterAvailable => ScanState::NoAdapter,
        error => explain_unknown(&details(error), &error.to_string()),
    }
}

/// An error's text with everything that tells it apart from others. What D-Bus and WinRT call their errors is not in the
/// text meant for people, and btleplug gives no other access to it.
fn details(error: &Error) -> String {
    format!("{error:?}")
}

fn says(details: &str, any: &[&str]) -> bool {
    any.iter().any(|part| details.contains(part))
}

fn explain_unknown(details: &str, text: &str) -> ScanState {
    if says(details, &["ServiceUnknown", "NameHasNoOwner", "Spawn."]) {
        ScanState::Failed(
            "The system's Bluetooth service is not running. Install the package “bluez” if it is missing, then run \
             “sudo systemctl enable --now bluetooth”."
                .into(),
        )
    } else if says(details, &["FileNotFound", "NoServer", "Failed to connect to socket"]) {
        ScanState::Failed(
            "The system message bus (D-Bus) cannot be reached, and Bluetooth needs it. Install and start “dbus” and \
             “bluez”."
                .into(),
        )
    } else if says(details, &["AccessDenied", "NotAuthorized"]) {
        ScanState::NotPermitted
    } else if says(details, &["org.bluez.Error.NotReady"]) {
        ScanState::AdapterOff
    } else {
        ScanState::Failed(format!("Bluetooth does not work at the moment: {}", sentence(text)))
    }
}

struct DeviceSeeker<'a> {
    adapter: Adapter,
    id: &'a str,
}

impl DeviceSeeker<'_> {
    fn device(&self, peripheral: Peripheral) -> Device {
        Device { adapter: self.adapter.clone(), peripheral }
    }
}

impl Seeker for DeviceSeeker<'_> {
    type Link = Device;

    async fn known(&self) -> Option<Device> {
        known(&self.adapter, self.id).await.map(|peripheral| self.device(peripheral))
    }

    async fn search(&self, limit: Duration, cancel: &CancelToken) -> Result<Option<Device>, TransportError> {
        const INTERVAL: Duration = Duration::from_millis(250);

        let mut scan = Scan::default();
        if let Err(problem) = scan.start(&self.adapter).await {
            scan.stop().await;
            return Err(TransportError::Other(problem.to_string()));
        }
        let end = Instant::now() + limit;
        let mut found = None;
        while found.is_none() && Instant::now() < end && !cancel.is_cancelled() {
            sleep(INTERVAL).await;
            for peripheral in peripherals(&self.adapter).await {
                if same_device(&peripheral.id().to_string(), self.id)
                    && let Ok(Some(properties)) = peripheral.properties().await
                    && is_advertising(&properties)
                {
                    found = Some(self.device(peripheral));
                    break;
                }
            }
        }
        // Also because some adapters connect badly while they scan.
        scan.stop().await;
        Ok(found)
    }
}

#[cfg(target_os = "macos")]
async fn known(adapter: &Adapter, id: &str) -> Option<Peripheral> {
    let id = uuid::Uuid::parse_str(id).ok()?;
    let options =
        btleplug::api::RetrievePeripheralsOptions { identifiers: Some(vec![id.into()]), ..Default::default() };
    adapter.retrieve_peripherals(options).await.ok()?.into_iter().next()
}

#[cfg(windows)]
async fn known(adapter: &Adapter, id: &str) -> Option<Peripheral> {
    let address: btleplug::api::BDAddr = id.parse().ok()?;
    adapter.add_peripheral(&address.into()).await.ok()
}

#[cfg(not(any(target_os = "macos", windows)))]
async fn known(adapter: &Adapter, id: &str) -> Option<Peripheral> {
    peripherals(adapter).await.into_iter().find(|peripheral| same_device(&peripheral.id().to_string(), id))
}

/// Whether two ids mean the same device. BlueZ puts the adapter in front (`hci0/dev_…`), and that can change when one is
/// plugged in again.
fn same_device(a: &str, b: &str) -> bool {
    !a.is_empty() && address(a) == address(b)
}

/// The part of an id that names the device.
fn address(id: &str) -> String {
    id.rsplit('/').next().unwrap_or_default().to_ascii_lowercase()
}

/// The part of an id that names the adapter, where there is one.
fn adapter_in(id: &str) -> Option<String> {
    id.split_once('/').map(|(adapter, _)| adapter.to_owned())
}

/// A peripheral, with the adapter that it belongs to.
struct Device {
    adapter: Adapter,
    peripheral: Peripheral,
}

impl Link for Device {
    async fn connect(&self) -> Result<(), String> {
        self.peripheral.connect().await.map_err(|error| error.to_string())
    }

    async fn services(&self) -> Result<Vec<Service>, String> {
        self.peripheral.discover_services().await.map_err(|error| error.to_string())?;
        Ok(self.peripheral.services().into_iter().collect())
    }

    async fn listen(&self, notify: &Characteristic) -> Result<BoxStream<'static, Vec<u8>>, String> {
        let values = self.peripheral.notifications().await.map_err(|error| error.to_string())?;
        self.peripheral
            .subscribe(notify)
            .await
            .map_err(|error| with_pairing_advice(&details(&error), error.to_string()))?;
        let (service, characteristic) = (notify.service_uuid, notify.uuid);
        Ok(values
            .filter_map(move |value| {
                let ours = value.uuid == characteristic && value.service_uuid == service;
                std::future::ready(ours.then_some(value.value))
            })
            .boxed())
    }

    async fn hints(&self) -> BoxStream<'static, ()> {
        let ours = self.peripheral.id();
        match self.adapter.events().await {
            Ok(events) => events
                .filter_map(move |event| {
                    std::future::ready(match event {
                        CentralEvent::DeviceDisconnected(id) if id == ours => Some(()),
                        CentralEvent::StateUpdate(_) => Some(()),
                        _ => None,
                    })
                })
                .boxed(),
            Err(error) => {
                log::debug!("watching the Bluetooth adapter: {error}");
                futures::stream::pending().boxed()
            }
        }
    }

    async fn state(&self) -> LinkState {
        match self.peripheral.is_connected().await {
            Ok(true) => LinkState::Up,
            Ok(false) => LinkState::Down(match self.adapter.adapter_state().await {
                Ok(CentralState::PoweredOff) => "Bluetooth was turned off.".into(),
                _ => "The Bluetooth device disconnected.".into(),
            }),
            Err(_) => LinkState::Unknown,
        }
    }

    fn payload(&self) -> usize {
        usable_payload(self.peripheral.mtu())
    }

    async fn write(&self, to: &Characteristic, bytes: &[u8], kind: WriteType) -> Result<(), WriteError> {
        self.peripheral.write(to, bytes, kind).await.map_err(|error| match error {
            Error::NotConnected => WriteError::Gone("The Bluetooth device disconnected.".into()),
            error => write_error(&details(&error), error.to_string()),
        })
    }

    async fn disconnect(&self) {
        if let Err(error) = self.peripheral.disconnect().await {
            log::debug!("disconnecting the Bluetooth device: {error}");
        }
    }
}

fn write_error(details: &str, text: String) -> WriteError {
    // GattCommunicationStatus(1) is WinRT's "unreachable".
    let disconnected =
        ["Device disconnected", "GattCommunicationStatus(1)", "org.bluez.Error.NotConnected", "Not connected"];
    if says(details, &disconnected) {
        WriteError::Gone("The Bluetooth device disconnected.".into())
    } else if says(details, &["no longer available", "no longer present", "rediscovery required", "UnknownObject"]) {
        // Firmware that restarts or updates itself can do this without disconnecting.
        WriteError::Gone("The Bluetooth device changed its services. Connect again.".into())
    } else if says(details, &["org.bluez.Error.InProgress", "ATT error: 0x11"]) {
        // 0x11 is a device that has no room for the write at the moment, and has not taken it.
        WriteError::Busy
    } else if says(details, &["Not paired"]) {
        // BlueZ calls this "not permitted" too, but no other kind of write would do any better.
        WriteError::Refused(text)
    } else if says(
        details,
        &["org.bluez.Error.NotPermitted", "org.bluez.Error.NotSupported", "ATT error: 0x03", "ATT error: 0x06"],
    ) {
        WriteError::Unsupported(text)
    } else {
        WriteError::Refused(text)
    }
}

/// macOS pairs by itself when a device asks for it. The others want it done beforehand.
fn with_pairing_advice(details: &str, text: String) -> String {
    // The numbers are WinRT's "protocol error" and "access denied".
    let about_pairing = [
        "uthenti",
        "ncrypt",
        "GattCommunicationStatus(2)",
        "GattCommunicationStatus(3)",
        "NotPermitted",
        "NotAuthorized",
    ];
    if cfg!(target_os = "macos") || !says(details, &about_pairing) {
        return text;
    }
    let advice = if cfg!(windows) {
        "The device may have to be paired first, in Settings › Bluetooth & devices."
    } else {
        "The device may have to be paired first, in the system's Bluetooth settings or with “bluetoothctl pair”."
    };
    format!("{} {advice}", sentence(&text))
}

/// The bytes that fit in one write: the MTU less the three of the header. Never less than the 20 that every device
/// takes, and never more than the 512 that a value may have.
fn usable_payload(mtu: u16) -> usize {
    usize::from(mtu).saturating_sub(3).clamp(20, 512)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_payload_is_the_mtu_less_the_header_within_what_bluetooth_allows() {
        assert_eq!(usable_payload(23), 20);
        assert_eq!(usable_payload(247), 244);
        assert_eq!(usable_payload(517), 512);
        assert_eq!(usable_payload(0), 20);
    }

    #[test]
    fn a_remembered_device_is_recognised_on_another_adapter_and_in_another_case() {
        assert!(same_device("hci1/dev_AA_BB_CC_DD_EE_FF", "hci0/dev_AA_BB_CC_DD_EE_FF"));
        assert!(same_device("6E400001-B5A3-F393-E0A9-E50E24DCCA9E", "6e400001-b5a3-f393-e0a9-e50e24dcca9e"));
        assert!(!same_device("hci0/dev_AA_BB_CC_DD_EE_FF", "hci0/dev_AA_BB_CC_DD_EE_00"));
        assert!(!same_device("", ""));
    }

    #[test]
    fn the_adapter_a_device_was_found_with_is_preferred_and_the_choice_is_always_the_same() {
        let best = |adapters: &[(&str, bool)], id: &str| {
            let candidates = adapters.iter().map(|(name, on)| Candidate { name: (*name).into(), on: *on });
            let preferred = adapter_in(id);
            candidates.min_by(|a, b| a.compare(b, preferred.as_deref())).map(|best| best.name)
        };
        let device = "hci1/dev_AA_BB_CC_DD_EE_FF";
        for adapters in [[("hci0", true), ("hci1", true)], [("hci1", true), ("hci0", true)]] {
            assert_eq!(best(&adapters, device).as_deref(), Some("hci1"));
            assert_eq!(best(&adapters, "hci7/dev_AA_BB_CC_DD_EE_FF").as_deref(), Some("hci0"));
            assert_eq!(best(&adapters, "").as_deref(), Some("hci0"));
        }
        assert_eq!(best(&[("hci1", false), ("hci0", true)], device).as_deref(), Some("hci0"));
        assert_eq!(best(&[("hci0", false), ("hci1", false)], device).as_deref(), Some("hci1"));
        assert_eq!(best(&[("hci10", true), ("hci2", true)], "").as_deref(), Some("hci2"));
    }

    #[test]
    fn a_scan_is_over_when_the_last_request_for_its_adapter_ends() {
        let mut requests = Requests(BTreeMap::new());
        requests.add("hci0");
        requests.add("hci0");
        requests.add("hci1");
        assert!(requests.remove("hci1"), "another adapter's scans do not count");
        assert!(!requests.remove("hci0"));
        assert!(requests.remove("hci0"));
    }

    #[test]
    fn bluetooth_problems_on_linux_come_with_something_to_do() {
        let explain = |name: &str| explain_unknown(&format!("Other(DbusError(D-Bus error: Oh no ({name})))"), "Oh no");
        assert!(explain("org.freedesktop.DBus.Error.ServiceUnknown").to_string().contains("systemctl"));
        assert!(explain("org.freedesktop.DBus.Error.FileNotFound").to_string().contains("dbus"));
        assert_eq!(explain("org.freedesktop.DBus.Error.AccessDenied"), ScanState::NotPermitted);
        assert_eq!(explain("org.bluez.Error.NotReady"), ScanState::AdapterOff);
        assert!(explain("org.bluez.Error.Failed").to_string().ends_with("Oh no."));
    }

    #[test]
    fn write_errors_are_told_apart() {
        let kind = |details: &str| write_error(details, "text".into());
        assert!(matches!(kind("RuntimeError(\"Device disconnected\")"), WriteError::Gone(_)));
        assert!(matches!(kind("RuntimeError(\"Characteristic no longer available\")"), WriteError::Gone(_)));
        assert!(matches!(kind("Windows UWP threw error on write: GattCommunicationStatus(1)"), WriteError::Gone(_)));
        assert!(matches!(kind("D-Bus error: In Progress (org.bluez.Error.InProgress)"), WriteError::Busy));
        assert!(matches!(kind("GattCommunicationStatus(2), ATT error: 0x11"), WriteError::Busy));
        assert!(matches!(kind("GattCommunicationStatus(2), ATT error: 0x03"), WriteError::Unsupported(_)));
        let dbus = |text: &str, name: &str| kind(&format!("Other(DbusError(D-Bus error: {text} (org.{name})))"));
        assert!(matches!(dbus("Write not permitted", "bluez.Error.NotPermitted"), WriteError::Unsupported(_)));
        assert!(matches!(dbus("Operation is not supported", "bluez.Error.NotSupported"), WriteError::Unsupported(_)));
        // These leave open whether the device has the bytes, or say that a plain write would not work either.
        assert!(matches!(dbus("No reply", "freedesktop.DBus.Error.NoReply"), WriteError::Refused(_)));
        assert!(matches!(dbus("Operation failed with ATT error: 0x0e", "bluez.Error.Failed"), WriteError::Refused(_)));
        assert!(matches!(dbus("Not paired", "bluez.Error.NotPermitted"), WriteError::Refused(_)));
        assert!(matches!(kind("GattCommunicationStatus(2)"), WriteError::Refused(_)));
        assert!(matches!(kind("RuntimeError(\"Writing is not permitted.\")"), WriteError::Refused(_)));
    }
}
