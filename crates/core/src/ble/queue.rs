//! Bytes waiting to be sent, and the callers waiting for them.

use std::collections::VecDeque;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Mutex, MutexGuard, PoisonError};

use tokio::sync::Notify;

use crate::transport::TransportError;

/// A queue with any number of writers and one sender, which takes a chunk with [`next`](Self::next) and
/// removes it with [`sent`](Self::sent) once the radio has accepted it.
#[derive(Default)]
pub(super) struct WriteQueue {
    state: Mutex<State>,
    filled: Notify,
}

#[derive(Default)]
struct State {
    bytes: VecDeque<u8>,
    /// How many bytes have left the queue since the start, sent or not.
    gone: u64,
    /// Counts the times the queue was emptied without sending, to recognise a chunk taken before that.
    generation: u64,
    waiting: Vec<Waiting>,
    closed: Option<TransportError>,
}

struct Waiting {
    /// The value of `gone` at which all of the caller's bytes are sent.
    until: u64,
    reply: SyncSender<Result<(), TransportError>>,
}

pub(super) struct Chunk {
    pub bytes: Vec<u8>,
    generation: u64,
}

impl WriteQueue {
    /// Adds bytes. Once the queue is closed they are ignored.
    pub fn push(&self, bytes: &[u8]) {
        let mut state = self.lock();
        if state.closed.is_none() {
            state.bytes.extend(bytes);
            drop(state);
            self.filled.notify_one();
        }
    }

    /// Adds bytes and waits until they are sent, abandoned, or the queue is closed.
    pub fn push_and_wait(&self, bytes: &[u8]) -> Result<(), TransportError> {
        let (reply, result) = sync_channel(1);
        let mut state = self.lock();
        if let Some(error) = &state.closed {
            return Err(error.clone());
        }
        if bytes.is_empty() {
            return Ok(());
        }
        state.bytes.extend(bytes);
        let until = state.gone + state.bytes.len() as u64;
        state.waiting.push(Waiting { until, reply });
        drop(state);
        self.filled.notify_one();
        result.recv().unwrap_or_else(|_| Err(TransportError::Other("The write was abandoned.".into())))
    }

    /// Waits for something to send and returns up to `limit()` bytes of it, leaving them in the queue.
    pub async fn next(&self, limit: impl Fn() -> usize) -> Chunk {
        loop {
            {
                let state = self.lock();
                if !state.bytes.is_empty() {
                    let bytes = state.bytes.iter().take(limit().max(1)).copied().collect();
                    return Chunk { bytes, generation: state.generation };
                }
            }
            self.filled.notified().await;
        }
    }

    /// Removes a chunk that was sent. Nothing happens if the queue was emptied in the meantime.
    pub fn sent(&self, chunk: &Chunk) {
        let mut state = self.lock();
        if chunk.generation != state.generation {
            return;
        }
        let count = chunk.bytes.len().min(state.bytes.len());
        state.bytes.drain(..count);
        state.gone += count as u64;
        let gone = state.gone;
        for done in state.waiting.extract_if(.., |waiting| waiting.until <= gone) {
            let _ = done.reply.send(Ok(()));
        }
    }

    /// Throws away everything waiting, and tells the waiting callers why.
    pub fn abandon(&self, why: TransportError) {
        self.lock().abandon(&why);
    }

    /// Abandons everything, now and from now on. The first reason given is the one that is kept.
    pub fn close(&self, why: TransportError) {
        let mut state = self.lock();
        state.abandon(&why);
        state.closed.get_or_insert(why);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn abandon(&mut self, why: &TransportError) {
        self.gone += self.bytes.len() as u64;
        self.bytes.clear();
        self.generation += 1;
        for waiting in self.waiting.drain(..) {
            let _ = waiting.reply.send(Err(why.clone()));
        }
    }
}
