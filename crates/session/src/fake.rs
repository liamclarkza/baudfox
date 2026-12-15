//! Devices that do not exist, for tests and for pictures of the app. Only built with the feature `fake`.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use baudfox_core::ble::CancelToken;
use baudfox_core::ports::{Port, PortKind};
use baudfox_core::settings::{LineSettings, LineStateOnOpen};
use baudfox_core::transport::{EventSink, ModemStatus, Transport, TransportError, TransportEvent};

use crate::connector::{Connection, Connector};

type Answer = Box<dyn FnMut(&[u8]) -> Vec<u8> + Send>;

#[derive(Default)]
struct State {
    events: Option<EventSink>,
    written: Vec<u8>,
    modem: ModemStatus,
    failures: VecDeque<TransportError>,
    rejected_settings: Option<TransportError>,
    absent: bool,
    held: bool,
}

/// A device whose far end is in the hands of the test.
#[derive(Default)]
pub struct FakeDevice {
    state: Mutex<State>,
    /// Apart from the rest, as an answer may go to another device that sends to this one at the same moment.
    answer: Mutex<Option<Answer>>,
    released: Condvar,
    opened: AtomicUsize,
}

impl FakeDevice {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn emit(&self, event: TransportEvent) {
        // Not while locked: what hears it may write back.
        let events = self.lock().events.clone();
        if let Some(events) = events {
            events(event);
        }
    }

    /// The device sends bytes. Nothing hears them while the port is closed.
    pub fn send(&self, bytes: &[u8]) {
        self.emit(TransportEvent::Data { at: SystemTime::now(), bytes: bytes.to_vec() });
    }

    /// Gives what the device sends back for each write.
    pub fn answer(&self, answer: impl FnMut(&[u8]) -> Vec<u8> + Send + 'static) {
        *self.answer.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(answer));
    }

    pub fn set_modem(&self, change: impl FnOnce(&mut ModemStatus)) {
        let status = {
            let mut state = self.lock();
            change(&mut state.modem);
            state.modem
        };
        self.emit(TransportEvent::Modem(status));
    }

    /// The device is unplugged.
    pub fn unplug(&self) {
        self.lock().absent = true;
        self.emit(TransportEvent::Closed { reason: "The device was disconnected.".into() });
        self.lock().events = None;
    }

    pub fn plug_in(&self) {
        self.lock().absent = false;
    }

    /// The next time the port is opened it fails like this. Several add up.
    pub fn fail_to_open(&self, error: TransportError) {
        self.lock().failures.push_back(error);
    }

    pub fn reject_settings(&self, error: TransportError) {
        self.lock().rejected_settings = Some(error);
    }

    /// Opening the port takes until [`FakeDevice::release`].
    pub fn hold(&self) {
        self.lock().held = true;
    }

    pub fn release(&self) {
        self.lock().held = false;
        self.released.notify_all();
    }

    pub fn is_open(&self) -> bool {
        self.lock().events.is_some()
    }

    /// How often the port was opened.
    pub fn times_opened(&self) -> usize {
        self.opened.load(Ordering::SeqCst)
    }

    /// What the device got since the last call.
    pub fn take_written(&self) -> Vec<u8> {
        std::mem::take(&mut self.lock().written)
    }
}

struct FakeTransport {
    device: Arc<FakeDevice>,
    line_control: bool,
}

impl Transport for FakeTransport {
    fn write(&self, bytes: &[u8]) {
        let _ = self.write_blocking(bytes, true);
    }

    fn write_blocking(&self, bytes: &[u8], _: bool) -> Result<(), TransportError> {
        let answer = {
            // Held for the whole of it, so that writes are answered in their order.
            let mut answer = self.device.answer.lock().unwrap_or_else(PoisonError::into_inner);
            {
                let mut state = self.device.lock();
                if state.events.is_none() {
                    return Err(TransportError::Other("The port is closed.".into()));
                }
                state.written.extend_from_slice(bytes);
            }
            answer.as_mut().map(|answer| answer(bytes)).unwrap_or_default()
        };
        if !answer.is_empty() {
            self.device.send(&answer);
        }
        Ok(())
    }

    fn cancel_pending_writes(&self) {}

    fn close(&self) {
        self.device.lock().events = None;
    }

    fn supports_line_control(&self) -> bool {
        self.line_control
    }

    fn apply(&self, _: &LineSettings) -> Result<(), TransportError> {
        self.device.lock().rejected_settings.take().map_or(Ok(()), Err)
    }

    fn set_dtr(&self, on: bool) {
        self.device.set_modem(|modem| modem.dtr = on);
    }

    fn set_rts(&self, on: bool) {
        self.device.set_modem(|modem| modem.rts = on);
    }

    fn pulse_dtr(&self, _: Duration) {}

    fn pulse_rts(&self, _: Duration) {}

    fn send_break(&self, _: Duration, _: bool) {}
}

/// Connects ports to made-up devices, by path.
#[derive(Default)]
pub struct FakeConnector {
    devices: Mutex<HashMap<String, Arc<FakeDevice>>>,
}

impl FakeConnector {
    /// The device at a path, which is made when it is first asked for.
    pub fn device(&self, path: &str) -> Arc<FakeDevice> {
        self.devices.lock().unwrap_or_else(PoisonError::into_inner).entry(path.to_owned()).or_default().clone()
    }
}

impl Connector for FakeConnector {
    fn connect(
        &self,
        port: &Port,
        name: &str,
        line: &LineSettings,
        events: EventSink,
        _: &CancelToken,
    ) -> Result<Connection, TransportError> {
        let device = self.device(&port.path);
        let modem = {
            let mut state = device.lock();
            while state.held {
                state = device.released.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
            if let Some(failure) = state.failures.pop_front() {
                return Err(failure);
            }
            if state.absent {
                return Err(TransportError::NotFound(format!("There is no device at {}.", port.path)));
            }
            if state.events.is_some() {
                return Err(TransportError::Busy(format!("{} is in use by another program.", port.path)));
            }
            state.events = Some(events.clone());
            state.modem.dtr = line.dtr_on_open == LineStateOnOpen::Assert;
            state.modem.rts = line.rts_on_open == LineStateOnOpen::Assert;
            state.modem
        };
        device.opened.fetch_add(1, Ordering::SeqCst);
        let (description, profile) = match &port.kind {
            PortKind::BluetoothLe { profile, .. } => {
                let profile = profile.clone().unwrap_or_else(baudfox_core::ble::nordic_uart);
                (format!("{name} via {} (MTU 247)", profile.name), Some(profile))
            }
            _ => {
                events(TransportEvent::Modem(modem));
                (format!("{} at {}", port.path, line.summary()), None)
            }
        };
        let transport = Arc::new(FakeTransport { device, line_control: !port.is_bluetooth_le() });
        Ok(Connection { transport, description, profile })
    }

    fn is_present(&self, port: &Port) -> bool {
        !self.device(&port.path).lock().absent
    }
}
