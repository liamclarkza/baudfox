//! A host for sessions in tests.

#![allow(dead_code, reason = "each test file uses a part of it")]

use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

use baudfox_core::ports::{Port, PortKind, UsbInfo};
use baudfox_core::store::SettingsStore;
use baudfox_session::fake::{FakeConnector, FakeDevice};
use baudfox_session::{Connector, Session, SessionOptions};
use baudfox_terminal::{Key, KeyModifiers};
use tempfile::TempDir;

/// Long enough for a busy computer; nothing waits this long unless it fails.
pub const LIMIT: Duration = Duration::from_secs(30);

/// A session with a host that does what the app does: update when woken and when something is due.
pub struct Host {
    pub session: Session,
    woken: Receiver<()>,
    pub store: Arc<SettingsStore>,
    pub folder: TempDir,
}

impl Host {
    pub fn new(port: Port, connector: Arc<dyn Connector>) -> Self {
        let folder = TempDir::new().unwrap();
        let store = Arc::new(SettingsStore::open(folder.path().join("settings.json")));
        store.update_preferences(|preferences| {
            preferences.receive_folder = Some(folder.path().join("received"));
            preferences.log_folder = Some(folder.path().join("logs"));
        });
        let (wake, woken) = channel();
        let options = SessionOptions { port, auto_name: "Board".into(), store: store.clone(), connector };
        let session = Session::new(options, move || {
            let _ = wake.send(());
        });
        Self { session, woken, store, folder }
    }

    /// A session on a made-up USB adapter.
    pub fn usb() -> (Self, Arc<FakeDevice>) {
        let connector = Arc::new(FakeConnector::default());
        let device = connector.device("/dev/fake0");
        (Self::new(usb_port("/dev/fake0"), connector), device)
    }

    pub fn open() -> (Self, Arc<FakeDevice>) {
        let (mut host, device) = Self::usb();
        host.session.connect();
        host.until("open", Session::is_open);
        (host, device)
    }

    pub fn until(&mut self, what: &str, mut done: impl FnMut(&Session) -> bool) {
        let end = Instant::now() + LIMIT;
        loop {
            self.session.update(Instant::now());
            if done(&self.session) {
                return;
            }
            assert!(Instant::now() < end, "never: {what}. State {:?}, shown:\n{}", self.session.state(), self.text());
            let due = self.session.next_deadline().unwrap_or(end).min(end);
            match self.woken.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => (),
                Err(error) => panic!("{error}"),
            }
        }
    }

    /// Whether something happens within a time, for things that should not.
    pub fn within(&mut self, limit: Duration, mut done: impl FnMut(&Session) -> bool) -> bool {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            self.session.update(Instant::now());
            if done(&self.session) {
                return true;
            }
            let _ = self.woken.recv_timeout(Duration::from_millis(10));
        }
        false
    }

    pub fn until_shown(&mut self, text: &str) {
        self.until(text, |session| shown(session).contains(text));
    }

    pub fn text(&self) -> String {
        shown(&self.session)
    }
}

pub fn shown(session: &Session) -> String {
    let lines = session.terminal().snapshot().lines.into_iter().map(|line| line.text.trim_end().to_owned());
    lines.collect::<Vec<_>>().join("\n").trim_end().to_owned()
}

pub fn usb_port(path: &str) -> Port {
    let usb = UsbInfo { vendor_id: 0x0403, product_id: 0x6001, serial_number: Some("A1".into()), ..UsbInfo::default() };
    Port { path: path.into(), kind: PortKind::Usb(usb) }
}

pub fn type_text(session: &mut Session, text: &str) {
    for character in text.chars() {
        let text = character.to_string();
        session.press(Key::Character { key: &text, text: Some(&text) }, KeyModifiers::default(), false);
    }
}
