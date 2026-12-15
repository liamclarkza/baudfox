//! A peripheral made of variables, for tests.

use std::collections::VecDeque;
use std::future::pending;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use btleplug::api::{CharPropFlags, Characteristic, NotificationQueues, Service, ValueNotification, WriteType};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::stream::BoxStream;
use tokio::sync::watch;
use uuid::Uuid;

use super::cancel::CancelToken;
use super::link::{Link, LinkState, Seeker, WriteError};
use super::profiles::nordic_uart;
use crate::transport::TransportError;

pub fn characteristic(uuid: Uuid, properties: CharPropFlags) -> Characteristic {
    Characteristic { uuid, service_uuid: Uuid::nil(), properties, descriptors: Default::default() }
}

pub fn service(uuid: Uuid, characteristics: impl IntoIterator<Item = Characteristic>) -> Service {
    let characteristics = characteristics.into_iter().map(|c| Characteristic { service_uuid: uuid, ..c }).collect();
    Service { uuid, primary: true, characteristics }
}

/// What a connection attempt does, unless it works.
pub enum Trouble {
    Fails(&'static str),
    Hangs,
    /// Connects, and then does not tell its services.
    HangsLater,
}

pub struct FakeDevice {
    pub services: Vec<Service>,
    pub payload: AtomicUsize,
    /// While false, writes wait.
    pub accepting: watch::Sender<bool>,
    pub up: AtomicBool,
    /// How often the state cannot be read.
    pub unreadable: AtomicU32,
    /// How often the state was asked for.
    pub asked: AtomicUsize,
    /// How many writes answer that another is under way.
    pub busy: AtomicU32,
    /// What becomes of writes with response, one after the other. They work once this is empty.
    pub responses: Mutex<VecDeque<WriteError>>,
    pub refuses_next: AtomicBool,
    pub written: Mutex<Vec<(Vec<u8>, WriteType)>>,
    pub trouble: Mutex<VecDeque<Trouble>>,
    pub disconnects: AtomicUsize,
    silent: AtomicBool,
    /// The very thing that btleplug uses on macOS and Windows, as far as losing data is concerned.
    incoming: NotificationQueues,
    hints: Mutex<Vec<UnboundedSender<()>>>,
}

impl FakeDevice {
    /// A Nordic UART whose receiving characteristic has these properties.
    pub fn new(write: CharPropFlags) -> Arc<Self> {
        let nus = nordic_uart();
        Self::with_services(vec![service(
            nus.service,
            [characteristic(nus.write, write), characteristic(nus.notify, CharPropFlags::NOTIFY)],
        )])
    }

    pub fn with_services(services: Vec<Service>) -> Arc<Self> {
        Arc::new(Self {
            services,
            payload: AtomicUsize::new(20),
            accepting: watch::Sender::new(true),
            up: AtomicBool::new(false),
            unreadable: AtomicU32::new(0),
            asked: AtomicUsize::new(0),
            busy: AtomicU32::new(0),
            responses: Mutex::default(),
            refuses_next: AtomicBool::new(false),
            written: Mutex::default(),
            trouble: Mutex::default(),
            disconnects: AtomicUsize::new(0),
            silent: AtomicBool::new(false),
            incoming: NotificationQueues::default(),
            hints: Mutex::default(),
        })
    }

    pub fn notify(&self, bytes: &[u8]) {
        let nus = nordic_uart();
        self.incoming.send(ValueNotification { uuid: nus.notify, service_uuid: nus.service, value: bytes.to_vec() });
    }

    /// What the system says when a device disconnected, whether that is still true or not.
    pub fn hint(&self) {
        self.hints.lock().unwrap().retain(|watcher| watcher.unbounded_send(()).is_ok());
    }

    pub fn drop_link(&self) {
        self.up.store(false, SeqCst);
        self.hint();
    }

    pub fn chunks(&self) -> Vec<Vec<u8>> {
        self.written.lock().unwrap().iter().map(|(bytes, _)| bytes.clone()).collect()
    }

    pub fn received(&self) -> Vec<u8> {
        self.chunks().concat()
    }

    pub fn kinds(&self) -> Vec<WriteType> {
        self.written.lock().unwrap().iter().map(|(_, kind)| *kind).collect()
    }
}

impl Link for Arc<FakeDevice> {
    async fn connect(&self) -> Result<(), String> {
        let trouble = self.trouble.lock().unwrap().pop_front();
        match trouble {
            None | Some(Trouble::HangsLater) => {
                self.silent.store(trouble.is_some(), SeqCst);
                self.up.store(true, SeqCst);
                Ok(())
            }
            Some(Trouble::Fails(why)) => Err(why.into()),
            Some(Trouble::Hangs) => pending().await,
        }
    }

    async fn services(&self) -> Result<Vec<Service>, String> {
        if self.silent.load(SeqCst) {
            pending::<()>().await;
        }
        Ok(self.services.clone())
    }

    async fn listen(&self, _notify: &Characteristic) -> Result<BoxStream<'static, Vec<u8>>, String> {
        Ok(self.incoming.subscribe().map(|notification| notification.value).boxed())
    }

    async fn hints(&self) -> BoxStream<'static, ()> {
        let (sender, receiver) = unbounded();
        self.hints.lock().unwrap().push(sender);
        receiver.boxed()
    }

    async fn state(&self) -> LinkState {
        self.asked.fetch_add(1, SeqCst);
        if self.unreadable.load(SeqCst) > 0 {
            self.unreadable.fetch_sub(1, SeqCst);
            LinkState::Unknown
        } else if self.up.load(SeqCst) {
            LinkState::Up
        } else {
            LinkState::Down("gone".into())
        }
    }

    fn payload(&self) -> usize {
        self.payload.load(SeqCst)
    }

    async fn write(&self, _to: &Characteristic, bytes: &[u8], kind: WriteType) -> Result<(), WriteError> {
        if self.busy.load(SeqCst) > 0 {
            self.busy.fetch_sub(1, SeqCst);
            return Err(WriteError::Busy);
        }
        if self.refuses_next.swap(false, SeqCst) {
            return Err(WriteError::Refused("not permitted".into()));
        }
        if kind == WriteType::WithResponse
            && let Some(error) = self.responses.lock().unwrap().pop_front()
        {
            return Err(error);
        }
        let mut accepting = self.accepting.subscribe();
        // Like a real one, it can leave a write unanswered when the device disappears.
        accepting.wait_for(|accepting| *accepting).await.map_err(|_| WriteError::Gone("gone".into()))?;
        self.written.lock().unwrap().push((bytes.to_vec(), kind));
        Ok(())
    }

    async fn disconnect(&self) {
        self.up.store(false, SeqCst);
        self.disconnects.fetch_add(1, SeqCst);
    }
}

#[derive(Default)]
pub struct FakeSeeker {
    pub known: Option<Arc<FakeDevice>>,
    pub in_range: Option<Arc<FakeDevice>>,
    pub searches: AtomicUsize,
}

impl Seeker for FakeSeeker {
    type Link = Arc<FakeDevice>;

    async fn known(&self) -> Option<Arc<FakeDevice>> {
        self.known.clone()
    }

    async fn search(&self, _limit: Duration, _cancel: &CancelToken) -> Result<Option<Arc<FakeDevice>>, TransportError> {
        self.searches.fetch_add(1, SeqCst);
        Ok(self.in_range.clone())
    }
}
