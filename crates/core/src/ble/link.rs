//! A connection, apart from the radio: reaching the device, setting it up, sending in order, noticing that it went away.
//!
//! One task sends and watches the link. A thread collects what the device sends, and another hands it to the
//! [`EventSink`], so that a slow receiver holds up neither sending nor collecting.

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, mpsc};
use std::thread::{self, ThreadId};
use std::time::{Duration, SystemTime};

use btleplug::api::{CharPropFlags, Characteristic, Service, WriteType};
use futures::StreamExt;
use futures::future::{Either, select};
use futures::stream::BoxStream;
use tokio::runtime::Handle;
use tokio::sync::{Notify, oneshot};
use tokio::time::{Instant, sleep, timeout, timeout_at};

use super::cancel::CancelToken;
use super::claims::Claim;
use super::profiles::{self, Uart};
use super::queue::WriteQueue;
use super::{BleConnection, short_uuid};
use crate::ports::BleProfile;
use crate::settings::LineSettings;
use crate::transport::{EventSink, Transport, TransportError, TransportEvent};

/// A peripheral, as far as a connection needs one. Errors are texts for the user.
pub(super) trait Link: Send + Sync + 'static {
    fn connect(&self) -> impl Future<Output = Result<(), String>> + Send;
    fn services(&self) -> impl Future<Output = Result<Vec<Service>, String>> + Send;
    /// Turns notifications on and returns them in order, without missing the first.
    fn listen(
        &self,
        notify: &Characteristic,
    ) -> impl Future<Output = Result<BoxStream<'static, Vec<u8>>, String>> + Send;
    /// Yields when it is worth asking for the state. It may miss changes and may yield for no reason.
    fn hints(&self) -> impl Future<Output = BoxStream<'static, ()>> + Send;
    fn state(&self) -> impl Future<Output = LinkState> + Send;
    /// Bytes that fit in one write now.
    fn payload(&self) -> usize;
    /// Completes when the system has taken the bytes, which for a write without response can be before they are sent.
    fn write(
        &self,
        to: &Characteristic,
        bytes: &[u8],
        kind: WriteType,
    ) -> impl Future<Output = Result<(), WriteError>> + Send;
    /// Disconnects, or gives up connecting. Harmless when there is nothing to disconnect.
    fn disconnect(&self) -> impl Future<Output = ()> + Send;
}

pub(super) enum LinkState {
    Up,
    Down(String),
    Unknown,
}

#[derive(Clone, Debug)]
pub(super) enum WriteError {
    /// The connection cannot be used any more.
    Gone(String),
    /// Another operation is under way; the same write can work in a moment.
    Busy,
    /// The device does not offer this kind of write, and has not taken the bytes.
    Unsupported(String),
    /// Anything else. The device may have taken the bytes all the same.
    Refused(String),
}

/// How to find a device.
pub(super) trait Seeker: Sync {
    type Link: Link;
    /// The device, if the system can name it without a scan. It need not be in range.
    fn known(&self) -> impl Future<Output = Option<Self::Link>> + Send;
    /// Scans until the device is seen, the time is up or the search is cancelled.
    fn search(
        &self,
        limit: Duration,
        cancel: &CancelToken,
    ) -> impl Future<Output = Result<Option<Self::Link>, TransportError>> + Send;
}

#[derive(Clone, Debug)]
pub(super) struct Limits {
    pub search: Duration,
    pub connect: Duration,
    /// For finding the service and turning notifications on, which can include the user answering a pairing prompt.
    pub setup: Duration,
    pub disconnect: Duration,
    /// How often to ask for the state when nothing hints at a change.
    pub check: Duration,
    /// Where the system takes writes without response faster than it sends them: every how many of them to ask for a
    /// response, so that they cannot pile up.
    pub acknowledge_every: Option<u32>,
    /// How long to ask again while the system is busy with something else.
    pub busy: Duration,
    /// After the link is lost, how long to wait for more of what the device still said, and how long in total.
    pub quiet: Duration,
    pub last_words: Duration,
    /// How long `close` waits for a call of the sink to return.
    pub callback: Duration,
}

/// Finds a device and connects to it.
pub(super) async fn reach<S: Seeker>(
    seeker: &S,
    name: &str,
    limits: &Limits,
    cancel: &CancelToken,
) -> Result<S::Link, TransportError> {
    let name = quoted(name);
    // Systems remember devices by an address or by a cache that may be out of date, so a failure is worth a scan.
    let mut trouble = None;
    if let Some(link) = cancel.unless_cancelled(seeker.known()).await? {
        match attempt(&link, limits, cancel).await {
            Ok(()) => return Ok(link),
            Err(Attempt::Cancelled(error)) => return Err(error),
            Err(Attempt::TimedOut) => return Err(not_found(&name)),
            Err(Attempt::Failed(error)) => trouble = Some(error),
        }
    }
    let Some(link) = seeker.search(limits.search, cancel).await? else {
        cancel.check()?;
        // A device that is not heard is switched off or away, whatever the system called it.
        if let Some(error) = trouble {
            log::info!("connecting to {name} failed, and a scan did not hear it: {error}");
        }
        return Err(not_found(&name));
    };
    match attempt(&link, limits, cancel).await {
        Ok(()) => Ok(link),
        Err(Attempt::Cancelled(error)) => Err(error),
        Err(Attempt::TimedOut) => Err(not_found(&name)),
        Err(Attempt::Failed(error)) => {
            Err(TransportError::Other(format!("Connecting to {name} failed: {}", sentence(&error))))
        }
    }
}

enum Attempt {
    Cancelled(TransportError),
    TimedOut,
    Failed(String),
}

async fn attempt(link: &impl Link, limits: &Limits, cancel: &CancelToken) -> Result<(), Attempt> {
    let failure = match cancel.unless_cancelled(timeout(limits.connect, link.connect())).await {
        Ok(Ok(Ok(()))) => return Ok(()),
        Ok(Ok(Err(error))) => Attempt::Failed(error),
        Ok(Err(_)) => Attempt::TimedOut,
        Err(cancelled) => Attempt::Cancelled(cancelled),
    };
    // Systems go on trying to connect until told otherwise.
    let _ = timeout(limits.disconnect, link.disconnect()).await;
    Err(failure)
}

fn not_found(name: &str) -> TransportError {
    TransportError::NotFound(format!(
        "{name} was not found. Check that it is switched on and in range, and that no other computer or phone is \
         connected to it."
    ))
}

/// A device's name as it appears in a sentence.
pub(super) fn quoted(name: &str) -> String {
    if name.is_empty() { "The Bluetooth device".into() } else { format!("“{name}”") }
}

/// Ends an error text from elsewhere with a full stop.
pub(super) fn sentence(text: &str) -> String {
    let text = text.trim();
    if text.ends_with(['.', '!', '?']) { text.into() } else { format!("{text}.") }
}

/// Finds the UART on a connected device, starts listening, and starts the connection's task and threads.
/// Disconnects if any of that fails. The claim is let go once the device is disconnected. Must run on a tokio runtime.
pub(super) async fn open<L: Link>(
    link: L,
    name: &str,
    profile: Option<&BleProfile>,
    sink: EventSink,
    limits: Limits,
    claim: Claim,
    cancel: &CancelToken,
) -> Result<BleConnection, TransportError> {
    let link = Arc::new(link);
    let shared = Arc::new(Shared::default());
    let result = match cancel.unless_cancelled(timeout(limits.setup, set_up(&*link, profile))).await {
        Err(cancelled) => Err(cancelled),
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(TransportError::Other(format!(
            "{} connected but did not finish setting up in time. If it needs pairing, pair it first.",
            quoted(name)
        ))),
    };
    let ready = result.and_then(|(uart, incoming)| {
        let lost = start_receiving(incoming, sink, &shared, &limits)
            .map_err(|error| TransportError::Other(format!("A Bluetooth thread could not be started: {error}.")))?;
        Ok((uart, lost))
    });
    let (uart, lost) = match ready {
        Ok(ready) => ready,
        Err(error) => {
            let _ = timeout(limits.disconnect, link.disconnect()).await;
            return Err(error);
        }
    };
    let payload = link.payload();
    let transport = BleTransport {
        shared: shared.clone(),
        let_go: limits.disconnect + Duration::from_secs(1),
        callback: limits.callback,
    };
    claim.opened();
    tokio::spawn(supervise(link, uart.write, shared, lost, limits, claim));
    Ok(BleConnection { transport: Arc::new(transport), profile: uart.profile, payload })
}

async fn set_up(
    link: &impl Link,
    wanted: Option<&BleProfile>,
) -> Result<(Uart, BoxStream<'static, Vec<u8>>), TransportError> {
    let services = link.services().await.map_err(|error| {
        TransportError::Other(format!("The device's services could not be read: {}", sentence(&error)))
    })?;
    let uart = profiles::choose(&services, wanted).ok_or_else(|| {
        TransportError::Unsupported(match wanted {
            Some(profile) => {
                if services.iter().any(|service| service.uuid == profile.service) {
                    let service = short_uuid(profile.service);
                    format!("The device's service {service} cannot be both written to and listened to.")
                } else {
                    format!("The device does not have the service “{}”.", profile.name)
                }
            }
            None => {
                "The device has no UART service: none of its services can be both written to and listened to.".into()
            }
        })
    })?;
    let incoming = link.listen(&uart.notify).await.map_err(|error| {
        TransportError::Other(format!("Notifications could not be turned on: {}", sentence(&error)))
    })?;
    Ok((uart, incoming))
}

/// Starts the threads that take what the device sends to the sink. To end them, say why the link was lost, or drop the
/// sender if it was closed on purpose.
fn start_receiving(
    incoming: BoxStream<'static, Vec<u8>>,
    sink: EventSink,
    shared: &Arc<Shared>,
    limits: &Limits,
) -> std::io::Result<oneshot::Sender<String>> {
    let (events, outbox) = mpsc::channel();
    let (lost, when_lost) = oneshot::channel();

    let gate = shared.clone();
    thread::Builder::new().name("bluetooth-events".into()).spawn(move || deliver(&outbox, &gate.gate, &sink))?;
    // On a thread of its own so that the time in the events is right however busy the runtime is.
    let runtime = Handle::current();
    let (quiet, last_words) = (limits.quiet, limits.last_words);
    thread::Builder::new()
        .name("bluetooth-receive".into())
        .spawn(move || runtime.block_on(collect(incoming, when_lost, &events, quiet, last_words)))?;
    Ok(lost)
}

#[derive(Default)]
struct Shared {
    queue: WriteQueue,
    stop: Notify,
    finished: Mutex<bool>,
    on_finished: Condvar,
    gate: Gate,
}

impl Shared {
    fn finish(&self) {
        *self.finished.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.on_finished.notify_all();
    }

    fn wait_until_finished(&self, limit: Duration) {
        let finished = self.finished.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = self.on_finished.wait_timeout_while(finished, limit, |finished| !*finished);
    }
}

/// Lets events through to the sink until the connection is closed.
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    idle: Condvar,
}

#[derive(Default)]
struct GateState {
    shut: bool,
    /// The thread that is in the sink at the moment.
    inside: Option<ThreadId>,
}

impl Gate {
    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `call` unless the gate is shut, and says whether it did.
    fn pass(&self, call: impl FnOnce()) -> bool {
        struct Inside<'a>(&'a Gate);
        impl Drop for Inside<'_> {
            fn drop(&mut self) {
                self.0.lock().inside = None;
                self.0.idle.notify_all();
            }
        }
        {
            let mut state = self.lock();
            if state.shut {
                return false;
            }
            state.inside = Some(thread::current().id());
        }
        let _inside = Inside(self);
        call();
        true
    }

    /// Stops calls from starting.
    fn shut(&self) {
        self.lock().shut = true;
    }

    /// Waits for a call under way to return, unless this is the thread making it.
    fn wait_until_idle(&self, limit: Duration) {
        let state = self.lock();
        if state.inside != Some(thread::current().id()) {
            let _ = self.idle.wait_timeout_while(state, limit, |state| state.inside.is_some());
        }
    }
}

fn deliver(events: &mpsc::Receiver<TransportEvent>, gate: &Gate, sink: &EventSink) {
    while let Ok(event) = events.recv() {
        if !gate.pass(|| sink(event)) {
            break;
        }
    }
}

/// Passes notifications on until the link is lost, then whatever is still on its way, then the reason.
/// `lost` is dropped without a reason when the connection was closed on purpose.
async fn collect(
    mut incoming: BoxStream<'static, Vec<u8>>,
    mut lost: oneshot::Receiver<String>,
    events: &mpsc::Sender<TransportEvent>,
    quiet: Duration,
    last_words: Duration,
) {
    let pass_on = |bytes: Vec<u8>| {
        if !bytes.is_empty() {
            let _ = events.send(TransportEvent::Data { at: SystemTime::now(), bytes });
        }
    };
    let reason = loop {
        match select(incoming.next(), &mut lost).await {
            Either::Left((Some(bytes), _)) => pass_on(bytes),
            Either::Left((None, _)) => break (&mut lost).await,
            Either::Right((reason, _)) => break reason,
        }
    };
    let Ok(reason) = reason else { return };
    // The last words of a device that crashed are often the interesting ones.
    let end = Instant::now() + last_words;
    while Instant::now() < end
        && let Ok(Some(bytes)) = timeout(quiet, incoming.next()).await
    {
        pass_on(bytes);
    }
    let _ = events.send(TransportEvent::Closed { reason });
}

async fn supervise<L: Link>(
    link: Arc<L>,
    write: Characteristic,
    shared: Arc<Shared>,
    lost: oneshot::Sender<String>,
    limits: Limits,
    claim: Claim,
) {
    let work = tokio::spawn(run(link.clone(), write, shared.clone(), limits.clone()));
    let reason = work.await.unwrap_or_else(|_| Some("Bluetooth stopped working unexpectedly.".into()));
    claim.closing();
    shared.queue.close(TransportError::Other(reason.clone().unwrap_or_else(|| CLOSED.into())));
    // Also when the device went away by itself: until then the system may hold on to it or reconnect by itself.
    let _ = timeout(limits.disconnect, link.disconnect()).await;
    drop(link);
    drop(claim);
    // Reported only now that the device can be connected to again, as that is what many do on hearing it.
    shared.finish();
    if let Some(reason) = reason {
        let _ = lost.send(reason);
    }
}

const CLOSED: &str = "The Bluetooth connection is closed.";

/// Runs the connection. Returns why it was lost, or `None` when it is to be closed.
async fn run<L: Link>(link: Arc<L>, write: Characteristic, shared: Arc<Shared>, limits: Limits) -> Option<String> {
    let sending = pin!(send(&*link, &write, &shared.queue, &limits));
    let watching = pin!(watch(&*link, limits.check));
    let stopping = pin!(shared.stop.notified());
    match select(stopping, select(sending, watching)).await {
        Either::Left(_) => None,
        Either::Right((either, _)) => Some(either.factor_first().0),
    }
}

/// Sends what is queued, one chunk at a time and in order. Returns why the link cannot be used any more.
async fn send(link: &impl Link, to: &Characteristic, queue: &WriteQueue, limits: &Limits) -> String {
    const PAUSE: Duration = Duration::from_millis(20);
    /// A device may hold up its sender for as long as it likes, but someone looking into it should find a trace.
    const STALLED: Duration = Duration::from_secs(10);

    let can_skip_response = to.properties.contains(CharPropFlags::WRITE_WITHOUT_RESPONSE);
    let mut acknowledge_every = limits.acknowledge_every.filter(|_| to.properties.contains(CharPropFlags::WRITE));
    let mut acknowledges = false;
    let mut unacknowledged = 0;
    let mut busy_since = None;
    loop {
        let chunk = queue.next(|| link.payload()).await;
        let checkpoint = can_skip_response && acknowledge_every.is_some_and(|every| unacknowledged + 1 >= every);
        let kind = if can_skip_response && !checkpoint { WriteType::WithoutResponse } else { WriteType::WithResponse };
        let mut write = pin!(link.write(to, &chunk.bytes, kind));
        let result = match timeout(STALLED, &mut write).await {
            Ok(result) => result,
            Err(_) => {
                log::warn!("the Bluetooth device has not taken a write for {} seconds", STALLED.as_secs());
                write.await
            }
        };
        if !matches!(result, Err(WriteError::Busy)) {
            busy_since = None;
        }
        match result {
            Ok(()) => {
                acknowledges |= checkpoint;
                unacknowledged = if checkpoint { 0 } else { unacknowledged + 1 };
                queue.sent(&chunk);
            }
            Err(WriteError::Gone(reason)) => {
                return match link.state().await {
                    LinkState::Down(better) => better,
                    _ => reason,
                };
            }
            Err(WriteError::Busy) if busy_since.get_or_insert_with(Instant::now).elapsed() < limits.busy => {
                sleep(PAUSE).await;
            }
            Err(WriteError::Unsupported(why)) if checkpoint && !acknowledges => {
                // It claims to respond to writes and does not. Send the chunk the plain way, and stop asking.
                log::debug!("the Bluetooth device does not respond to writes: {why}");
                acknowledge_every = None;
            }
            Err(error) => {
                if let LinkState::Down(reason) = link.state().await {
                    return reason;
                }
                let why = match error {
                    WriteError::Refused(why) | WriteError::Unsupported(why) => sentence(&why),
                    _ => "it stayed busy.".into(),
                };
                log::warn!("the Bluetooth device did not take {} bytes: {why}", chunk.bytes.len());
                // What follows the gap would only confuse the device.
                queue.abandon(TransportError::Other(format!("The Bluetooth device did not take the data: {why}")));
                unacknowledged = 0;
                busy_since = None;
            }
        }
    }
}

/// Returns why the link went down.
async fn watch(link: &impl Link, check: Duration) -> String {
    /// A state that cannot be read this often in a row means that the system no longer knows the device.
    const DOUBTS: u32 = 3;

    let mut hints = link.hints().await.chain(futures::stream::pending());
    let mut doubts = 0;
    loop {
        // Hints are never believed by themselves: one can be left over from an earlier connection to the same
        // device, and a real one can get lost.
        match link.state().await {
            LinkState::Up => doubts = 0,
            LinkState::Down(reason) => return reason,
            LinkState::Unknown => doubts += 1,
        }
        if doubts >= DOUBTS {
            return "The Bluetooth device is no longer available.".into();
        }
        let _ = timeout_at(Instant::now() + check, hints.next()).await;
    }
}

struct BleTransport {
    shared: Arc<Shared>,
    /// How long `close` waits for the system to let go of the device.
    let_go: Duration,
    /// How long it then waits for a call of the sink to return.
    callback: Duration,
}

impl BleTransport {
    fn begin_closing(&self) {
        self.shared.gate.shut();
        self.shared.queue.close(TransportError::Other(CLOSED.into()));
        self.shared.stop.notify_one();
    }
}

impl Transport for BleTransport {
    fn write(&self, bytes: &[u8]) {
        self.shared.queue.push(bytes);
    }

    /// There is no pacing over Bluetooth LE, so `paced` has no effect.
    fn write_blocking(&self, bytes: &[u8], _paced: bool) -> Result<(), TransportError> {
        self.shared.queue.push_and_wait(bytes)
    }

    /// A chunk the system already has is still sent, ahead of later writes.
    fn cancel_pending_writes(&self) {
        self.shared.queue.abandon(TransportError::Other("The write was cancelled.".into()));
    }

    fn close(&self) {
        self.begin_closing();
        self.shared.wait_until_finished(self.let_go);
        self.shared.gate.wait_until_idle(self.callback);
    }

    fn supports_line_control(&self) -> bool {
        false
    }

    fn apply(&self, _settings: &LineSettings) -> Result<(), TransportError> {
        Ok(())
    }

    fn set_dtr(&self, _on: bool) {}
    fn set_rts(&self, _on: bool) {}
    fn pulse_dtr(&self, _duration: Duration) {}
    fn pulse_rts(&self, _duration: Duration) {}
    fn send_break(&self, _duration: Duration, _drop_dtr: bool) {}
}

impl Drop for BleTransport {
    fn drop(&mut self) {
        self.begin_closing();
    }
}
