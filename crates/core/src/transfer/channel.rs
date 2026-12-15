//! The byte pipe between a connection and a transfer protocol that runs on a thread of its own.

use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::TransferError;
use crate::transport::TransportError;

/// Received bytes held for a protocol that is not reading. What arrives beyond this is dropped, which the
/// protocols treat like any other loss on the line.
const MAX_BUFFERED: usize = 64 << 20;

/// How long the bytes that tell the other side to stop may take to leave.
const ABORT_GRACE: Duration = Duration::from_secs(2);

/// Interval at which a write that outlives a cancel is released again.
const RELEASE_INTERVAL: Duration = Duration::from_millis(100);
const MAX_RELEASES: usize = 50;

type Writer = Box<dyn Fn(&[u8]) -> Result<(), TransportError> + Send + Sync>;
type CancelHook = Box<dyn Fn() + Send + Sync>;

/// Connects a running transfer to the device. Clones are handles to the same channel.
///
/// The connection's side calls [`feed`](Self::feed) with what arrives and [`disconnect`](Self::disconnect)
/// when the device goes away; the user's side calls [`cancel`](Self::cancel). None of them block.
/// [`run`](super::run) reads and writes on the transfer's thread. Make a new channel for each transfer.
#[derive(Clone)]
pub struct TransferChannel(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    writer: Writer,
    on_cancel: CancelHook,
    /// Multiplies every wait, so that tests of timeouts do not take minutes.
    time_scale: f64,
}

#[derive(Default)]
struct State {
    buffer: VecDeque<u8>,
    cancelled: bool,
    /// The protocol has ended. What may still be sent tells the other side to stop, and is not to be cancelled.
    ended: bool,
    /// Why the connection ended, once it has.
    lost: Option<String>,
    /// Counts writes; `writing` says whether the latest is still under way.
    write_number: u64,
    writing: bool,
    /// Calls of the cancel hook that may still be running or repeated.
    releasing: usize,
}

impl TransferChannel {
    /// `writer` sends bytes and returns once the connection has taken them; an error from it ends the transfer.
    /// `on_cancel` must make a `writer` call that is stuck return, and may be called from any thread and more
    /// than once. With a [`Transport`](crate::transport::Transport) these are `write_blocking` and
    /// `cancel_pending_writes`.
    pub fn new(
        writer: impl Fn(&[u8]) -> Result<(), TransportError> + Send + Sync + 'static,
        on_cancel: impl Fn() + Send + Sync + 'static,
    ) -> Self {
        Self::with_time_scale(writer, on_cancel, 1.0)
    }

    pub(super) fn with_time_scale(
        writer: impl Fn(&[u8]) -> Result<(), TransportError> + Send + Sync + 'static,
        on_cancel: impl Fn() + Send + Sync + 'static,
        time_scale: f64,
    ) -> Self {
        Self(Arc::new(Shared {
            state: Mutex::default(),
            changed: Condvar::new(),
            writer: Box::new(writer),
            on_cancel: Box::new(on_cancel),
            time_scale,
        }))
    }

    /// Hands over received bytes. Returns at once.
    pub fn feed(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        trace("received", bytes);
        let mut state = self.0.lock();
        let room = MAX_BUFFERED.saturating_sub(state.buffer.len());
        if bytes.len() > room {
            log::warn!("file transfer is not keeping up: dropped {} received bytes", bytes.len() - room);
        }
        state.buffer.extend(&bytes[..bytes.len().min(room)]);
        self.0.changed.notify_all();
    }

    /// Ends the transfer because the device is gone. Bytes that arrived before that are still read.
    pub fn disconnect(&self, reason: &str) {
        self.0.lock().lost.get_or_insert_with(|| reason.to_owned());
        self.0.changed.notify_all();
    }

    /// Stops the transfer: a blocked read returns, a blocked write is released through the cancel hook, and the
    /// other side is told to stop. Returns at once; the transfer has ended when [`run`](super::run) returns.
    ///
    /// Calling it again, or once the transfer has ended, does nothing. The cancel hook would abandon the bytes
    /// that tell the other side to stop, or what the user has typed since.
    pub fn cancel(&self) {
        let stuck = {
            let mut state = self.0.lock();
            if state.cancelled || state.ended {
                return;
            }
            state.cancelled = true;
            state.releasing += 1;
            self.0.changed.notify_all();
            state.writing.then_some(state.write_number)
        };
        (self.0.on_cancel)();
        // A write that was about to start when the hook ran is not covered by that call.
        if let Some(number) = stuck {
            let shared = self.0.clone();
            let repeat = move || {
                shared.release_write(number, RELEASE_INTERVAL);
                shared.released();
            };
            if thread::Builder::new().name("transfer-cancel".into()).spawn(repeat).is_ok() {
                return;
            }
        }
        self.0.released();
    }

    /// What arrived and no protocol has read. Once the transfer has ended, this is what the device said next: a
    /// bootloader may confirm the last block and go on talking in one breath.
    pub fn take_unread(&self) -> Vec<u8> {
        self.0.lock().buffer.drain(..).collect()
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.lock().cancelled
    }

    /// The moment `duration` from now.
    pub(super) fn deadline(&self, duration: Duration) -> Instant {
        Instant::now() + duration.mul_f64(self.0.time_scale)
    }

    /// Sends bytes. Blocks until the connection has taken them.
    pub(super) fn write(&self, bytes: &[u8]) -> Result<(), TransferError> {
        {
            let mut state = self.0.lock();
            state.check()?;
            if let Some(reason) = &state.lost {
                return Err(TransferError::LinkLost(reason.clone()));
            }
            state.begin_write();
        }
        trace("sent", bytes);
        let result = (self.0.writer)(bytes);
        self.0.end_write();
        match result {
            // The hook makes a stuck write fail; that is the cancel, not a lost device.
            _ if self.is_cancelled() => Err(TransferError::Cancelled),
            Ok(()) => Ok(()),
            Err(error) => Err(TransferError::LinkLost(error.to_string())),
        }
    }

    /// Ends the transfer: from now on a cancel does nothing. `farewell` tells the other side to stop and may be
    /// empty; it is sent also after a cancel, and given up after a moment when flow control holds it back.
    /// Returns once the cancel hook is no longer running.
    pub(super) fn end(&self, farewell: &[u8]) {
        let number = {
            let mut state = self.0.lock();
            state.ended = true;
            // The cancel hook abandons writes, so this one waits until the hook is done.
            let wait = self.0.changed.wait_timeout_while(state, ABORT_GRACE, |state| state.releasing > 0);
            let mut state = wait.unwrap_or_else(PoisonError::into_inner).0;
            if farewell.is_empty() || state.lost.is_some() {
                return;
            }
            state.begin_write()
        };
        trace("sent", farewell);
        thread::scope(|scope| {
            let watch = thread::Builder::new().name("transfer-abort".into());
            if watch.spawn_scoped(scope, || self.0.release_write(number, ABORT_GRACE)).is_ok() {
                let _ = (self.0.writer)(farewell);
            }
            self.0.end_write();
        });
    }

    pub(super) fn has_input(&self) -> bool {
        !self.0.lock().buffer.is_empty()
    }

    /// The next byte, or None when `timeout` passes without one.
    pub(super) fn read_byte(&self, timeout: Duration) -> Result<Option<u8>, TransferError> {
        self.read_byte_by(self.deadline(timeout))
    }

    /// The next byte, or None at `deadline`.
    pub(super) fn read_byte_by(&self, deadline: Instant) -> Result<Option<u8>, TransferError> {
        Ok(self.wait_for_input(deadline)?.and_then(|mut state| state.buffer.pop_front()))
    }

    /// Reads `count` bytes, or fewer when `gap` passes without one.
    pub(super) fn read_up_to(&self, count: usize, gap: Duration) -> Result<Vec<u8>, TransferError> {
        let mut out = Vec::with_capacity(count);
        while out.len() < count {
            let Some(mut state) = self.wait_for_input(self.deadline(gap))? else { break };
            let take = state.buffer.len().min(count - out.len());
            out.extend(state.buffer.drain(..take));
        }
        Ok(out)
    }

    /// Throws away input until none arrives for `quiet`, or `most` bytes are gone.
    pub(super) fn purge(&self, quiet: Duration, most: usize) -> Result<(), TransferError> {
        for _ in 0..most {
            if self.read_byte(quiet)?.is_none() {
                break;
            }
        }
        Ok(())
    }

    /// Throws away what has arrived so far.
    pub(super) fn discard_input(&self) {
        self.0.lock().buffer.clear();
    }

    /// Waits until there is input. None at `deadline`.
    fn wait_for_input(&self, deadline: Instant) -> Result<Option<MutexGuard<'_, State>>, TransferError> {
        let mut state = self.0.lock();
        loop {
            state.check()?;
            if !state.buffer.is_empty() {
                return Ok(Some(state));
            }
            if let Some(reason) = &state.lost {
                return Err(TransferError::LinkLost(reason.clone()));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            state = self.0.changed.wait_timeout(state, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn end_write(&self) {
        self.lock().writing = false;
        self.changed.notify_all();
    }

    fn released(&self) {
        self.lock().releasing -= 1;
        self.changed.notify_all();
    }

    /// Returns when write `number` has ended. If it has not after `grace`, calls the cancel hook until it does.
    fn release_write(&self, number: u64, grace: Duration) {
        let mut wait = grace;
        for _ in 0..MAX_RELEASES {
            let under_way = |state: &mut State| state.writing && state.write_number == number;
            let (state, timeout) =
                self.changed.wait_timeout_while(self.lock(), wait, under_way).unwrap_or_else(PoisonError::into_inner);
            drop(state);
            if !timeout.timed_out() {
                return;
            }
            (self.on_cancel)();
            wait = RELEASE_INTERVAL;
        }
    }
}

impl State {
    fn check(&self) -> Result<(), TransferError> {
        if self.cancelled { Err(TransferError::Cancelled) } else { Ok(()) }
    }

    fn begin_write(&mut self) -> u64 {
        self.write_number += 1;
        self.writing = true;
        self.write_number
    }
}

/// Logs the start of each piece of traffic, for finding out why a transfer with some device fails.
fn trace(direction: &str, bytes: &[u8]) {
    log::trace!("{direction} {}: {}", bytes.len(), bytes[..bytes.len().min(64)].escape_ascii());
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    const LONG: Duration = Duration::from_secs(30);

    fn silent() -> TransferChannel {
        TransferChannel::new(|_| Ok(()), || {})
    }

    #[test]
    fn a_read_returns_nothing_at_its_deadline() {
        let channel = silent();
        assert_eq!(channel.read_byte(Duration::from_millis(20)), Ok(None));
        channel.feed(b"abc");
        assert_eq!(channel.read_up_to(5, Duration::from_millis(20)), Ok(b"abc".to_vec()));
    }

    #[test]
    fn cancel_releases_a_blocked_read_and_calls_the_hook_once() {
        let (called, calls) = mpsc::channel();
        let channel = TransferChannel::new(|_| Ok(()), move || called.send(()).unwrap());
        let remote = channel.clone();
        let canceller = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            remote.cancel();
            remote.cancel();
        });
        let start = Instant::now();
        assert_eq!(channel.read_byte(LONG), Err(TransferError::Cancelled));
        assert!(start.elapsed() < Duration::from_secs(10));
        canceller.join().unwrap();
        assert_eq!(calls.try_iter().count(), 1);
        assert!(channel.is_cancelled());
        assert_eq!(channel.write(b"x"), Err(TransferError::Cancelled));
    }

    #[test]
    fn a_lost_device_ends_reads_after_the_bytes_that_arrived() {
        let channel = silent();
        channel.feed(b"a");
        channel.disconnect("unplugged");
        channel.disconnect("later reason");
        assert_eq!(channel.read_byte(LONG), Ok(Some(b'a')));
        assert_eq!(channel.read_byte(LONG), Err(TransferError::LinkLost("unplugged".into())));
        assert_eq!(channel.write(b"x"), Err(TransferError::LinkLost("unplugged".into())));
    }

    #[test]
    fn a_failed_write_is_a_lost_device() {
        let channel = TransferChannel::new(|_| Err(TransportError::Other("gone".into())), || {});
        assert_eq!(channel.write(b"x"), Err(TransferError::LinkLost("gone".into())));
    }

    /// A writer that blocks until the hook releases it, forgetting releases that come before it blocks: what a
    /// port stopped by flow control does.
    fn stalled() -> (TransferChannel, mpsc::Receiver<Vec<u8>>) {
        let gate = Arc::new((Mutex::new(0u32), Condvar::new()));
        let (started, writes) = mpsc::channel();
        let hook = gate.clone();
        let channel = TransferChannel::new(
            move |bytes| {
                started.send(bytes.to_vec()).unwrap();
                // Time for a cancel to slip in between the start of the call and the wait.
                thread::sleep(Duration::from_millis(150));
                let releases = gate.0.lock().unwrap();
                let before = *releases;
                let _released = gate.1.wait_while(releases, |releases| *releases == before).unwrap();
                Err(TransportError::Other("abandoned".into()))
            },
            move || {
                *hook.0.lock().unwrap() += 1;
                hook.1.notify_all();
            },
        );
        (channel, writes)
    }

    #[test]
    fn cancel_releases_a_write_that_starts_to_block_just_after_it() {
        let (channel, writes) = stalled();
        let remote = channel.clone();
        let writer = thread::spawn(move || channel.write(b"data"));
        writes.recv().unwrap();
        remote.cancel();
        assert_eq!(writer.join().unwrap(), Err(TransferError::Cancelled));
    }

    #[test]
    fn the_other_side_is_told_to_stop_only_once_the_cancel_hook_is_done() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let (hook, writer) = (events.clone(), events.clone());
        let (begun, hook_begins) = mpsc::channel();
        let channel = TransferChannel::new(
            move |_| {
                writer.lock().unwrap().push("write");
                Ok(())
            },
            move || {
                begun.send(()).unwrap();
                thread::sleep(Duration::from_millis(300));
                hook.lock().unwrap().push("hook done");
            },
        );
        let remote = channel.clone();
        let canceller = thread::spawn(move || remote.cancel());
        hook_begins.recv().unwrap();
        channel.end(b"stop");
        assert_eq!(*events.lock().unwrap(), ["hook done", "write"]);
        canceller.join().unwrap();
    }

    #[test]
    fn telling_the_other_side_to_stop_does_not_hang_on_a_stalled_line() {
        let (channel, writes) = stalled();
        channel.cancel();
        let start = Instant::now();
        channel.end(b"stop");
        assert!(start.elapsed() < Duration::from_secs(20));
        assert_eq!(writes.try_recv().unwrap(), b"stop");
    }
}
