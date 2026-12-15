//! What other threads tell a session, kept until its own thread gets to it.

use std::mem;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

use baudfox_core::logger::LogError;
use baudfox_core::transfer::{TransferChannel, TransferOutcome, TransferProgress};
use baudfox_core::transport::{EventSink, ModemStatus, TransportError, TransportEvent};

use crate::connector::Connection;

/// `link` and `transfer` say which connection or transfer a message is about; the session ignores those it has since
/// given up.
pub(crate) enum Message {
    Opened {
        link: u64,
        result: Result<Connection, TransportError>,
    },
    Received {
        link: u64,
        at: SystemTime,
        bytes: Vec<u8>,
        /// False when a file transfer had the line, so that these were not for the terminal.
        for_terminal: bool,
    },
    Modem {
        link: u64,
        status: ModemStatus,
    },
    Lost {
        link: u64,
        reason: String,
    },
    /// What a transfer left unread when it ended, which was counted and shown in hex when it came.
    Unread {
        link: u64,
        at: SystemTime,
        bytes: Vec<u8>,
    },
    /// A transfer sent bytes. `shown` are those that the hex view shows: files as they are, but not protocol blocks.
    Sent {
        link: u64,
        count: u64,
        shown: Vec<u8>,
    },
    Progress {
        transfer: u64,
        progress: TransferProgress,
    },
    TransferEnded {
        transfer: u64,
        outcome: TransferOutcome,
    },
    LogFailed {
        log: u64,
        error: LogError,
    },
    LogClosed {
        path: PathBuf,
        failure: Option<LogError>,
    },
}

#[derive(Default)]
struct Inner {
    messages: Vec<Message>,
    /// The connection whose events count.
    link: u64,
    /// Set until the connection is there: what it has said already. It comes after the news that it is there.
    early: Option<Vec<Message>>,
    transfer: Option<Listening>,
}

/// A transfer that gets what the device sends.
struct Listening {
    link: u64,
    channel: TransferChannel,
    /// Whether the bytes belong to the protocol and so stay out of the terminal.
    owns_input: bool,
}

/// Where the messages wait. `wake` is called, from any thread, when there is a first one.
pub(crate) struct Queue {
    inner: Mutex<Inner>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Queue {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { inner: Mutex::default(), wake: Box::new(wake) })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn post(&self, message: Message) {
        self.post_to(self.lock(), message);
    }

    fn post_to(&self, mut inner: MutexGuard<'_, Inner>, message: Message) {
        let first = inner.messages.is_empty();
        match (inner.messages.last_mut(), message) {
            // Only the newest counts.
            (Some(Message::Progress { transfer, progress }), Message::Progress { transfer: same, progress: newer })
                if *transfer == same =>
            {
                *progress = newer;
            }
            (_, message) => inner.messages.push(message),
        }
        drop(inner);
        if first {
            (self.wake)();
        }
    }

    pub fn take(&self) -> Vec<Message> {
        mem::take(&mut self.lock().messages)
    }

    /// Takes what there is, after which only events of `link` come in. They wait until [`Queue::opened`].
    pub fn take_and_switch_to(&self, link: u64) -> Vec<Message> {
        let mut inner = self.lock();
        inner.link = link;
        inner.early = Some(Vec::new());
        mem::take(&mut inner.messages)
    }

    /// Hands over what came of opening `link`. If the session has given it up, the connection is closed here, so that
    /// the port is free when this returns.
    pub fn opened(&self, link: u64, result: Result<Connection, TransportError>) {
        let mut inner = self.lock();
        if inner.link == link {
            let early = inner.early.take().unwrap_or_default();
            let news = std::iter::once(Message::Opened { link, result }).chain(early);
            let first = inner.messages.is_empty();
            inner.messages.extend(news);
            drop(inner);
            if first {
                (self.wake)();
            }
        } else {
            drop(inner);
            if let Ok(connection) = result {
                connection.transport.close();
            }
        }
    }

    /// From now on what `link` receives goes to the transfer too, or only to it.
    pub fn start_transfer(&self, link: u64, channel: TransferChannel, owns_input: bool) {
        self.lock().transfer = Some(Listening { link, channel, owns_input });
    }

    /// Gives the line back to the terminal, in the same step as the message that says so.
    pub fn end_transfer(&self, transfer: u64, outcome: TransferOutcome) {
        let mut inner = self.lock();
        let listening = inner.transfer.take();
        // After a failure, what is left may be any part of the protocol.
        let unread = listening.filter(|listening| listening.owns_input && outcome.result.is_ok()).map(|listening| {
            Message::Unread { link: listening.link, at: SystemTime::now(), bytes: listening.channel.take_unread() }
        });
        let first = inner.messages.is_empty();
        inner.messages.push(Message::TransferEnded { transfer, outcome });
        inner.messages.extend(unread);
        drop(inner);
        if first {
            (self.wake)();
        }
    }

    /// Where the transport of `link` delivers its events.
    pub fn sink(self: &Arc<Self>, link: u64) -> EventSink {
        let queue = self.clone();
        Arc::new(move |event| {
            let mut inner = queue.lock();
            if inner.link != link {
                return;
            }
            let transfer = inner.transfer.as_ref().filter(|transfer| transfer.link == link);
            let message = match event {
                TransportEvent::Data { at, bytes } => {
                    if let Some(transfer) = transfer {
                        transfer.channel.feed(&bytes);
                    }
                    let for_terminal = transfer.is_none_or(|transfer| !transfer.owns_input);
                    Message::Received { link, at, bytes, for_terminal }
                }
                TransportEvent::Modem(status) => Message::Modem { link, status },
                TransportEvent::Closed { reason } => {
                    if let Some(transfer) = transfer {
                        transfer.channel.disconnect(&reason);
                    }
                    Message::Lost { link, reason }
                }
            };
            match &mut inner.early {
                Some(early) => early.push(message),
                None => queue.post_to(inner, message),
            }
        })
    }
}
