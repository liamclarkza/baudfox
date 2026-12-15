//! The threads that keep an open port running.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock};
use std::thread::{self, ThreadId};
use std::time::{Duration, Instant, SystemTime};

use super::device::{Device, READ_WAIT};
use super::errors;
use crate::settings::{FlowControl, LineSettings};
use crate::transport::{EventSink, ModemStatus, Transport, TransportError, TransportEvent};

const MAX_BREAK: Duration = Duration::from_secs(10);

/// How long closing waits for output that the driver has taken and not sent yet.
const CLOSE_GRACE: Duration = Duration::from_millis(100);

/// How long closing waits for a driver to let go of the device. Some take half a minute over output that does not
/// move, and nothing but the output moving shortens that.
const CLOSE_LIMIT: Duration = Duration::from_secs(1);

/// Fast enough for what a driver holds to be gone in a moment, and within reach of nearly every adapter.
const HURRIED_BAUD_RATE: u32 = 921_600;

/// How long closing waits for an event that is being handled. Only a handler that itself waits for whoever is
/// closing the port takes this long, and then going on is what ends the wait.
const HANDLER_GRACE: Duration = Duration::from_secs(1);

/// Looks at the modem lines that fail in a row before the device counts as gone. Some drivers report nothing
/// else when it is unplugged; some fail now and then for no reason.
const MODEM_FAILURES: u32 = 10;

/// The connection is open.
const OPEN: u8 = 0;
/// The device went away.
const LOST: u8 = 1;
/// Someone called `close`.
const CLOSED: u8 = 2;

/// An open serial port.
pub(super) struct Link {
    shared: Arc<Shared>,
}

struct Shared {
    phase: AtomicU8,
    /// Every use of the device holds this for reading, and never for long. Taking the device out closes it, so
    /// having the lock for writing is what makes sure that nothing is using it any more.
    device: RwLock<Option<Box<dyn Device>>>,
    /// What the line runs at.
    settings: Mutex<LineSettings>,
    /// Held while the line is being set up.
    configuring: Mutex<()>,
    /// Goes up to abandon the writes issued so far.
    generation: AtomicU64,
    /// The break condition is on.
    breaking: AtomicBool,
    /// Why a write failed. The reader reports it, after the data that came before.
    write_failure: Mutex<Option<String>>,
    jobs: Sender<Job>,
    line_jobs: Sender<LineJob>,
    events: EventSink,
    reader: Mutex<Reader>,
    reader_changed: Condvar,
}

#[derive(Default)]
struct Reader {
    thread: Option<ThreadId>,
    finished: bool,
}

/// Work for the thread that writes.
enum Job {
    Write(Write),
    Break { duration: Duration, drop_dtr: bool },
    Stop,
}

struct Write {
    bytes: Vec<u8>,
    generation: u64,
    char_delay: Duration,
    line_delay: Duration,
    done: Option<Sender<Result<(), TransportError>>>,
}

/// Work for the thread that drives DTR and RTS.
enum LineJob {
    Set(Line, bool),
    Pulse(Line, Duration),
    /// Starts or ends a long break, which keeps DTR low. The sender hears when that is done.
    HoldDtr(bool, Sender<()>),
    Stop,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    Dtr,
    Rts,
}

impl Line {
    fn set(self, device: &dyn Device, on: bool) -> io::Result<()> {
        match self {
            Line::Dtr => device.set_dtr(on),
            Line::Rts => device.set_rts(on),
        }
    }

    fn state(self, status: ModemStatus) -> bool {
        match self {
            Line::Dtr => status.dtr,
            Line::Rts => status.rts,
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Link {
    /// Takes over a device that is already running at `settings`.
    pub(super) fn start(
        device: Box<dyn Device>,
        settings: LineSettings,
        events: EventSink,
    ) -> Result<Self, TransportError> {
        let (jobs, job_queue) = channel();
        let (line_jobs, line_queue) = channel();
        let shared = Arc::new(Shared {
            phase: AtomicU8::new(OPEN),
            device: RwLock::new(Some(device)),
            settings: Mutex::new(settings),
            configuring: Mutex::new(()),
            generation: AtomicU64::new(0),
            breaking: AtomicBool::new(false),
            write_failure: Mutex::new(None),
            jobs,
            line_jobs,
            events,
            // Until there is a reader there is none to wait for.
            reader: Mutex::new(Reader { thread: None, finished: true }),
            reader_changed: Condvar::new(),
        });
        // Dropping this closes the port again if a thread cannot be started.
        let link = Self { shared: shared.clone() };
        let spawn = |name: &str, run: Box<dyn FnOnce() + Send>| {
            thread::Builder::new()
                .name(format!("serial {name}"))
                .spawn(run)
                .map_err(|error| TransportError::Other(format!("Could not start a thread for the port: {error}.")))
        };
        let (writer, lines, reader) = (shared.clone(), shared.clone(), shared.clone());
        spawn("writer", Box::new(move || writer.write_jobs(&job_queue)))?;
        spawn("lines", Box::new(move || lines.line_jobs(&line_queue)))?;
        lock(&shared.reader).finished = false;
        if let Err(error) = spawn("reader", Box::new(move || reader.read_until_closed())) {
            lock(&shared.reader).finished = true;
            return Err(error);
        }
        Ok(link)
    }

    fn queue_write(&self, bytes: &[u8], paced: bool, done: Option<Sender<Result<(), TransportError>>>) -> bool {
        let (char_delay, line_delay) = if paced { self.shared.delays() } else { (Duration::ZERO, Duration::ZERO) };
        let generation = self.shared.generation.load(Ordering::SeqCst);
        let write = Write { bytes: bytes.to_vec(), generation, char_delay, line_delay, done };
        self.shared.is_open() && self.shared.jobs.send(Job::Write(write)).is_ok()
    }

    fn line_job(&self, job: LineJob) {
        // The thread is gone only when the port is closed, and then there is nothing to set.
        let _ = self.shared.line_jobs.send(job);
    }
}

impl Transport for Link {
    fn write(&self, bytes: &[u8]) {
        if !bytes.is_empty() {
            self.queue_write(bytes, true, None);
        }
    }

    fn write_blocking(&self, bytes: &[u8], paced: bool) -> Result<(), TransportError> {
        let (done, result) = channel();
        if !self.queue_write(bytes, paced, Some(done)) {
            return Err(self.shared.not_open());
        }
        // The other end is dropped unused when the port closes before the write's turn comes.
        result.recv().unwrap_or_else(|_| Err(self.shared.not_open()))
    }

    fn cancel_pending_writes(&self) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Blocks for the moment it takes to let go of the device, or up to a tenth of a second while the last bytes
    /// go out; bytes still queued are dropped. A driver that is stuck is waited for, but not for longer than a
    /// second: the device is then free only when the driver is done, and the log says so. No event begins after
    /// this returns. An event that is being handled on another thread is also waited for up to a second.
    fn close(&self) {
        self.shared.close();
    }

    fn supports_line_control(&self) -> bool {
        true
    }

    /// Blocks while the driver changes the settings, which takes milliseconds.
    fn apply(&self, settings: &LineSettings) -> Result<(), TransportError> {
        self.shared.apply(settings)
    }

    fn set_dtr(&self, on: bool) {
        self.line_job(LineJob::Set(Line::Dtr, on));
    }

    fn set_rts(&self, on: bool) {
        self.line_job(LineJob::Set(Line::Rts, on));
    }

    fn pulse_dtr(&self, duration: Duration) {
        self.line_job(LineJob::Pulse(Line::Dtr, duration));
    }

    fn pulse_rts(&self, duration: Duration) {
        self.line_job(LineJob::Pulse(Line::Rts, duration));
    }

    /// The break waits its turn behind bytes already queued and lasts at most ten seconds. With `drop_dtr`, DTR
    /// stays low to the end: a state set meanwhile takes effect then, and a pulse of DTR is left out.
    fn send_break(&self, duration: Duration, drop_dtr: bool) {
        let _ = self.shared.jobs.send(Job::Break { duration: duration.min(MAX_BREAK), drop_dtr });
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.shared.close();
    }
}

impl Shared {
    fn is_open(&self) -> bool {
        self.phase.load(Ordering::SeqCst) == OPEN
    }

    /// Uses the device, unless the connection is over.
    fn with_device<R>(&self, use_device: impl FnOnce(&dyn Device) -> R) -> Option<R> {
        if !self.is_open() {
            return None;
        }
        let device = self.device.read().unwrap_or_else(PoisonError::into_inner);
        // It may have closed while waiting for the lock.
        if !self.is_open() {
            return None;
        }
        device.as_deref().map(use_device)
    }

    fn not_open(&self) -> TransportError {
        match self.phase.load(Ordering::SeqCst) {
            LOST => TransportError::NotFound(errors::DISCONNECTED.to_owned()),
            _ => TransportError::Other("The port is closed.".to_owned()),
        }
    }

    fn delays(&self) -> (Duration, Duration) {
        let settings = lock(&self.settings);
        let delay = |ms: u32, max: u32| Duration::from_millis(ms.min(max).into());
        (
            delay(settings.char_delay_ms, LineSettings::MAX_CHAR_DELAY_MS),
            delay(settings.line_delay_ms, LineSettings::MAX_LINE_DELAY_MS),
        )
    }

    fn apply(&self, new: &LineSettings) -> Result<(), TransportError> {
        errors::check(new)?;
        let _configuring = lock(&self.configuring);
        let old = lock(&self.settings).clone();
        if !self.is_open() {
            return Err(self.not_open());
        }
        if !same_line(&old, new) {
            match self.with_device(|device| device.configure(new)) {
                None => return Err(self.not_open()),
                Some(Ok(())) => (),
                Some(Err(error)) => {
                    if let Some(Err(error)) = self.with_device(|device| device.configure(&old)) {
                        log::warn!("could not go back to {}: {error}", old.summary());
                    }
                    return Err(errors::configuring(new, &error));
                }
            }
        }
        lock(&self.settings).clone_from(new);
        Ok(())
    }

    // MARK: Closing

    fn close(&self) {
        let before = self.phase.swap(CLOSED, Ordering::SeqCst);
        self.generation.fetch_add(1, Ordering::SeqCst);
        if let Some(device) = self.device.read().unwrap_or_else(PoisonError::into_inner).as_deref() {
            device.interrupt();
        }
        self.stop_workers();
        self.release(before == OPEN);

        let mut reader = lock(&self.reader);
        let deadline = Instant::now() + HANDLER_GRACE;
        // An event handler that closes the port is running on the reader, which cannot wait for itself.
        while !reader.finished && reader.thread != Some(thread::current().id()) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                log::warn!("the port closed while an event was still being handled");
                return;
            }
            reader = self.reader_changed.wait_timeout(reader, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn stop_workers(&self) {
        let _ = self.jobs.send(Job::Stop);
        let _ = self.line_jobs.send(LineJob::Stop);
    }

    /// Lets go of the device, which waits for a read or write in progress.
    fn release(&self, let_output_go: bool) {
        // Held to the end, so that whoever else closes the port waits as well.
        let mut slot = self.device.write().unwrap_or_else(PoisonError::into_inner);
        let Some(device) = slot.take() else { return };
        let breaking = self.breaking.swap(false, Ordering::SeqCst);
        let settings = lock(&self.settings).clone();
        let (done, closed) = channel();
        let close = move || {
            if breaking {
                let _ = device.set_break(false);
            }
            if let_output_go {
                clear_output(&*device, settings);
            }
            drop(device);
            let _ = done.send(());
        };
        // The driver decides how long closing takes, and the caller can be drawing the window. If there is no thread
        // to be had, dropping `close` unused closes the device here.
        let started = thread::Builder::new().name("serial close".to_owned()).spawn(close);
        if started.is_ok() && closed.recv_timeout(CLOSE_LIMIT) == Err(RecvTimeoutError::Timeout) {
            log::warn!("the driver is still closing the port; it cannot be opened again until that is done");
        }
    }

    /// Ends the connection because the device is gone. Runs on the reader.
    fn lose(&self, reason: String) {
        if self.phase.compare_exchange(OPEN, LOST, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return;
        }
        self.stop_workers();
        // Before the event: while the old device is held, the system gives a returning one another name.
        self.release(false);
        if self.phase.load(Ordering::SeqCst) == LOST {
            (self.events)(TransportEvent::Closed { reason });
        }
    }

    // MARK: Reading

    fn read_until_closed(&self) {
        struct Finished<'a>(&'a Shared);
        impl Drop for Finished<'_> {
            fn drop(&mut self) {
                lock(&self.0.reader).finished = true;
                self.0.reader_changed.notify_all();
            }
        }
        lock(&self.reader).thread = Some(thread::current().id());
        let _finished = Finished(self);

        let mut buffer = vec![0; 64 * 1024];
        let mut modem = ModemPoll::default();
        // Set by a failed write. What the device sent before that still counts, if there is an end to it.
        let mut ending: Option<(String, Instant)> = None;
        loop {
            match modem.poll(self) {
                ModemReport::Unchanged => (),
                ModemReport::Changed(status) => self.emit(TransportEvent::Modem(status)),
                ModemReport::Gone => return self.lose(errors::DISCONNECTED.to_owned()),
            }
            if ending.is_none() {
                let reason = lock(&self.write_failure).take();
                ending = reason.map(|reason| (reason, Instant::now() + READ_WAIT * 5));
            }
            let started = Instant::now();
            let Some(result) = self.with_device(|device| device.read(&mut buffer)) else { return };
            match result {
                Ok(0) => rest_if_hasty(started),
                Ok(count) => {
                    modem.failures = 0;
                    self.emit(TransportEvent::Data { at: SystemTime::now(), bytes: buffer[..count].to_vec() });
                }
                Err(error) => return self.lose(errors::lost(&error)),
            }
            if let Some((reason, _)) = ending.take_if(|(_, end)| matches!(result, Ok(0)) || Instant::now() >= *end) {
                return self.lose(reason);
            }
        }
    }

    fn emit(&self, event: TransportEvent) {
        if self.is_open() {
            (self.events)(event);
        }
    }

    // MARK: Writing

    fn write_jobs(&self, queue: &Receiver<Job>) {
        for job in queue {
            if !self.is_open() {
                return;
            }
            match job {
                Job::Write(write) => {
                    let result = self.send(&write);
                    if let Some(done) = write.done {
                        // The caller is always waiting for this.
                        let _ = done.send(result);
                    }
                }
                Job::Break { duration, drop_dtr } => self.hold_break(duration, drop_dtr),
                Job::Stop => return,
            }
        }
    }

    fn send(&self, write: &Write) -> Result<(), TransportError> {
        for (piece, delay) in pieces(&write.bytes, write.char_delay, write.line_delay) {
            self.send_piece(piece, write.generation)?;
            self.pause(delay, || self.generation.load(Ordering::SeqCst) == write.generation);
        }
        Ok(())
    }

    fn send_piece(&self, mut bytes: &[u8], generation: u64) -> Result<(), TransportError> {
        while !bytes.is_empty() {
            if self.generation.load(Ordering::SeqCst) != generation && self.is_open() {
                return Err(TransportError::Other("Sending was cancelled.".to_owned()));
            }
            let started = Instant::now();
            match self.with_device(|device| device.write(bytes)) {
                None => return Err(self.not_open()),
                Some(Ok(0)) => rest_if_hasty(started),
                Some(Ok(count)) => bytes = &bytes[count..],
                Some(Err(error)) => {
                    let reason = errors::lost(&error);
                    *lock(&self.write_failure) = Some(reason.clone());
                    return Err(TransportError::NotFound(reason));
                }
            }
        }
        Ok(())
    }

    /// Sleeps in short steps, so that closing or cancelling is not held up by a long delay.
    fn pause(&self, duration: Duration, go_on: impl Fn() -> bool) {
        let end = Instant::now() + duration;
        while self.is_open() && go_on() {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            thread::sleep(left.min(Duration::from_millis(20)));
        }
    }

    // MARK: Break

    fn hold_break(&self, duration: Duration, drop_dtr: bool) {
        // Output already on its way leaves first, unless flow control holds it.
        let deadline = Instant::now() + Duration::from_secs(1);
        while let Some(Ok(true)) = self.with_device(|device| device.output_pending()) {
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let has_lines = matches!(self.with_device(|device| device.modem_status()), Some(Ok(_)));
        if drop_dtr {
            self.hold_dtr(true);
        }
        self.breaking.store(true, Ordering::SeqCst);
        let held = self.with_device(|device| device.set_break(true).is_ok());
        if held == Some(true) {
            self.pause(duration, || true);
        }
        // If the port closed meanwhile, closing it ends the break.
        self.with_device(|device| {
            if held == Some(true) {
                let _ = device.set_break(false);
            }
            self.breaking.store(false, Ordering::SeqCst);
        });
        // A pseudo-terminal has no line to hold low.
        if held == Some(false) && has_lines {
            self.imitate_break();
        }
        if drop_dtr {
            self.hold_dtr(false);
        }
    }

    /// Has the thread that drives DTR hold it low or stop doing so, and waits until it has. Everything that
    /// changes DTR goes through that thread, so that each change sees the ones asked for before it.
    fn hold_dtr(&self, hold: bool) {
        let (done, result) = channel();
        if self.line_jobs.send(LineJob::HoldDtr(hold, done)).is_ok() {
            // An error means that the port is closing.
            let _ = result.recv();
        }
    }

    /// For drivers that cannot send a break: a zero byte at a very low rate holds the line low for longer than a
    /// byte takes at any usual rate.
    fn imitate_break(&self) {
        let mut slow = lock(&self.settings).clone();
        let accepted = [50, 75, 110, 300].into_iter().any(|rate| {
            slow.baud_rate = rate;
            let _configuring = lock(&self.configuring);
            matches!(self.with_device(|device| device.configure(&slow)), Some(Ok(())))
        });
        if accepted {
            let _ = self.send_piece(&[0], self.generation.load(Ordering::SeqCst));
            self.pause(Duration::from_millis(250), || true);
        }
        let _configuring = lock(&self.configuring);
        let settings = lock(&self.settings).clone();
        if let Some(Err(error)) = self.with_device(|device| device.configure(&settings)) {
            log::warn!("could not go back to {} after a break: {error}", settings.summary());
        }
    }

    // MARK: DTR and RTS

    fn line_jobs(&self, queue: &Receiver<LineJob>) {
        // Pulses under way: when each ends, and the state to go back to.
        let mut pulses: Vec<(Line, Instant, bool)> = Vec::new();
        // During a long break, the state that DTR gets when it ends.
        let mut dtr_after_break: Option<bool> = None;
        loop {
            let next = pulses.iter().map(|&(_, end, _)| end.saturating_duration_since(Instant::now())).min();
            let job = match next {
                Some(wait) => queue.recv_timeout(wait),
                None => queue.recv().map_err(RecvTimeoutError::from),
            };
            match job {
                Ok(LineJob::Set(line, on)) => {
                    pulses.retain(|&(pulsed, ..)| pulsed != line);
                    match &mut dtr_after_break {
                        Some(after) if line == Line::Dtr => *after = on,
                        _ => self.set_line(line, on),
                    }
                }
                Ok(LineJob::Pulse(Line::Dtr, _)) if dtr_after_break.is_some() => (),
                Ok(LineJob::Pulse(line, duration)) => {
                    let end = Instant::now() + duration.min(MAX_BREAK);
                    if let Some(pulse) = pulses.iter_mut().find(|(pulsed, ..)| *pulsed == line) {
                        pulse.1 = end;
                    } else if let Some(Ok(status)) = self.with_device(|device| device.modem_status()) {
                        let on = line.state(status);
                        self.set_line(line, !on);
                        pulses.push((line, end, on));
                    }
                }
                Ok(LineJob::HoldDtr(true, done)) => {
                    // A pulse under way is over, and what it would have gone back to counts.
                    let pulsed = pulses.iter().position(|&(line, ..)| line == Line::Dtr).map(|i| pulses.remove(i).2);
                    let now = match self.with_device(|device| device.modem_status()) {
                        Some(Ok(status)) => Some(status.dtr),
                        _ => None,
                    };
                    dtr_after_break = pulsed.or(now);
                    if dtr_after_break.is_some() && now != Some(false) {
                        self.set_line(Line::Dtr, false);
                    }
                    let _ = done.send(());
                }
                Ok(LineJob::HoldDtr(false, done)) => {
                    if dtr_after_break.take() == Some(true) {
                        self.set_line(Line::Dtr, true);
                    }
                    let _ = done.send(());
                }
                Ok(LineJob::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => (),
            }
            pulses.retain(|&(line, end, on)| {
                let running = Instant::now() < end;
                if !running {
                    self.set_line(line, on);
                }
                running
            });
        }
    }

    fn set_line(&self, line: Line, on: bool) {
        if let Some(Err(error)) = self.with_device(|device| line.set(device, on)) {
            log::debug!("could not set DTR or RTS: {error}");
        }
    }
}

/// Gets the driver's output out of the way of closing, which waits for it: half a minute on Linux if flow control
/// holds it up.
fn clear_output(device: &dyn Device, settings: LineSettings) {
    let is_pending = || device.output_pending().unwrap_or(false);
    let deadline = Instant::now() + CLOSE_GRACE;
    while is_pending() {
        if Instant::now() >= deadline {
            let _ = device.discard_output();
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    // The drivers of USB adapters on Linux have no way to discard output, so it has to leave by the line. What the
    // adapter itself holds does not count as pending there, and closing waits for that as well.
    let is_stuck = is_pending();
    let may_be_held = match settings.flow_control {
        FlowControl::None => false,
        FlowControl::RtsCts => device.modem_status().is_ok_and(|status| !status.cts),
        // Nothing tells whether the other side has sent an XOFF.
        FlowControl::XonXoff => true,
    };
    if !is_stuck && !may_be_held {
        return;
    }
    // An error leaves as much changed as the driver allows, and there is nothing else to try.
    let mut line = LineSettings { flow_control: FlowControl::None, ..settings };
    let _ = device.configure(&line);
    if is_stuck && line.baud_rate < HURRIED_BAUD_RATE {
        line.baud_rate = HURRIED_BAUD_RATE;
        let _ = device.configure(&line);
    }
}

/// Keeps track of the modem lines between looks.
#[derive(Default)]
struct ModemPoll {
    last: Option<ModemStatus>,
    next: Option<Instant>,
    failures: u32,
    absent: bool,
}

enum ModemReport {
    Unchanged,
    Changed(ModemStatus),
    Gone,
}

impl ModemPoll {
    /// Looks at the lines if it is time to.
    fn poll(&mut self, shared: &Shared) -> ModemReport {
        let now = Instant::now();
        if self.absent || self.next.is_some_and(|next| now < next) {
            return ModemReport::Unchanged;
        }
        // A little early is better than a whole read late.
        self.next = Some(now + READ_WAIT * 9 / 10);
        match shared.with_device(|device| device.modem_status()) {
            None => ModemReport::Unchanged,
            Some(Ok(status)) => {
                self.failures = 0;
                if self.last.replace(status) == Some(status) {
                    ModemReport::Unchanged
                } else {
                    ModemReport::Changed(status)
                }
            }
            Some(Err(_)) => {
                self.failures += 1;
                let exhausted = self.failures >= MODEM_FAILURES;
                if exhausted && self.last.is_some() {
                    return ModemReport::Gone;
                }
                self.absent = exhausted;
                ModemReport::Unchanged
            }
        }
    }
}

/// Reads and writes that do nothing are supposed to take their time about it. If a driver returns at once
/// instead, this keeps the loop around it from using a whole processor.
fn rest_if_hasty(started: Instant) {
    if started.elapsed() < Duration::from_millis(1) {
        thread::sleep(Duration::from_millis(5));
    }
}

/// Whether two settings mean the same to the driver. Delays are ours to keep, and the states of DTR and RTS on
/// open are for the next time; changing the line for those would disturb it for nothing.
fn same_line(a: &LineSettings, b: &LineSettings) -> bool {
    (a.baud_rate, a.data_bits, a.parity, a.stop_bits, a.flow_control)
        == (b.baud_rate, b.data_bits, b.parity, b.stop_bits, b.flow_control)
}

/// Cuts bytes up where there is a delay to make, with the delay after each piece. CR LF is one line ending.
fn pieces(bytes: &[u8], char_delay: Duration, line_delay: Duration) -> impl Iterator<Item = (&[u8], Duration)> {
    let ends_line = move |i: usize| bytes[i] == b'\n' || (bytes[i] == b'\r' && bytes.get(i + 1) != Some(&b'\n'));
    let mut start = 0;
    std::iter::from_fn(move || {
        if start >= bytes.len() {
            return None;
        }
        let end = if !char_delay.is_zero() {
            start + 1
        } else if !line_delay.is_zero() {
            (start..bytes.len()).find(|&i| ends_line(i)).map_or(bytes.len(), |i| i + 1)
        } else {
            bytes.len()
        };
        let delay = if ends_line(end - 1) { char_delay + line_delay } else { char_delay };
        let piece = &bytes[start..end];
        start = end;
        Some((piece, delay))
    })
}

#[cfg(test)]
mod tests;
