//! Sessions when things happen in an awkward order, or go wrong.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use baudfox_core::ble::CancelToken;
use baudfox_core::ports::{Port, PortKind};
use baudfox_core::settings::LineSettings;
use baudfox_core::store::SettingsStore;
use baudfox_core::transfer::{TransferOptions, TransferProtocol};
use baudfox_core::transport::{EventSink, Transport, TransportError, TransportEvent};
use baudfox_session::fake::FakeConnector;
use baudfox_session::{Connection, Connector, Session, SessionOptions, State, TransferRequest, auto_name};
use common::{Host, LIMIT, shown, usb_port};
use tempfile::TempDir;

/// A connector whose ports say something before they are known to be open, and which notes their settings.
#[derive(Default)]
struct Talkative {
    inner: FakeConnector,
    early: Mutex<Vec<TransportEvent>>,
    opened_with: Mutex<Vec<u32>>,
    applied: Arc<AtomicUsize>,
}

impl Connector for Talkative {
    fn connect(
        &self,
        port: &Port,
        name: &str,
        line: &LineSettings,
        events: EventSink,
        cancel: &CancelToken,
    ) -> Result<Connection, TransportError> {
        self.opened_with.lock().unwrap().push(line.baud_rate);
        let mut connection = self.inner.connect(port, name, line, events.clone(), cancel)?;
        for event in self.early.lock().unwrap().drain(..) {
            events(event);
        }
        connection.transport = Arc::new(Counting(connection.transport, self.applied.clone()));
        Ok(connection)
    }

    fn is_present(&self, port: &Port) -> bool {
        self.inner.is_present(port)
    }
}

/// Counts how often settings are applied.
struct Counting(Arc<dyn Transport>, Arc<AtomicUsize>);

impl Transport for Counting {
    fn write(&self, bytes: &[u8]) {
        self.0.write(bytes);
    }
    fn write_blocking(&self, bytes: &[u8], paced: bool) -> Result<(), TransportError> {
        self.0.write_blocking(bytes, paced)
    }
    fn cancel_pending_writes(&self) {
        self.0.cancel_pending_writes();
    }
    fn close(&self) {
        self.0.close();
    }
    fn supports_line_control(&self) -> bool {
        true
    }
    fn apply(&self, line: &LineSettings) -> Result<(), TransportError> {
        self.1.fetch_add(1, Ordering::SeqCst);
        self.0.apply(line)
    }
    fn set_dtr(&self, on: bool) {
        self.0.set_dtr(on);
    }
    fn set_rts(&self, on: bool) {
        self.0.set_rts(on);
    }
    fn pulse_dtr(&self, _: Duration) {}
    fn pulse_rts(&self, _: Duration) {}
    fn send_break(&self, _: Duration, _: bool) {}
}

fn talkative(early: Vec<TransportEvent>) -> (Host, Arc<Talkative>) {
    let connector = Arc::new(Talkative { early: Mutex::new(early), ..Talkative::default() });
    (Host::new(usb_port("/dev/fake0"), connector.clone()), connector)
}

#[test]
fn a_port_that_is_lost_while_it_opens_does_not_stay_open() {
    let (mut host, _) = talkative(vec![TransportEvent::Closed { reason: "gone".into() }]);
    host.session.connect();
    host.until("waiting", |session| *session.state() == State::Waiting);
}

#[test]
fn what_comes_first_is_logged_and_answered_like_the_rest() {
    let greeting = TransportEvent::Data { at: SystemTime::now(), bytes: b"greeting \x1b[6n\r\n".to_vec() };
    let (mut host, connector) = talkative(vec![greeting]);
    host.store.update_preferences(|preferences| preferences.auto_log = true);
    host.session.connect();
    host.until_shown("greeting");
    let path = host.session.log_file().unwrap().to_owned();
    assert!(!connector.inner.device("/dev/fake0").take_written().is_empty());
    host.session.shut_down(LIMIT);
    assert!(std::fs::read_to_string(path).unwrap().contains("greeting"));
}

#[test]
fn a_rate_chosen_while_the_port_opens_is_used() {
    let (mut host, connector) = talkative(Vec::new());
    let device = connector.inner.device("/dev/fake0");
    device.hold();
    host.session.connect();
    while connector.opened_with.lock().unwrap().is_empty() {
        std::thread::yield_now();
    }
    host.session.set_baud_rate(9600);
    device.release();
    host.until("open", Session::is_open);
    assert_eq!((host.session.settings().line.baud_rate, connector.applied.load(Ordering::SeqCst)), (9600, 1));
}

#[test]
fn a_board_that_is_back_before_its_loss_is_noticed_is_connected_again() {
    let (mut host, device) = Host::open();
    device.unplug();
    device.plug_in();
    host.session.device_appeared(usb_port("/dev/fake0"));
    host.until("waiting", |session| *session.state() == State::Waiting);
    assert!(host.within(Duration::from_secs(5), Session::is_open));
}

#[test]
fn a_device_that_bounces_is_still_waited_for() {
    let (mut host, device) = Host::open();
    device.unplug();
    host.until("waiting", |session| *session.state() == State::Waiting);
    // Seen for a moment, and gone again before the port could be opened.
    host.session.device_appeared(usb_port("/dev/fake0"));
    host.session.follow_ports(&[]);
    assert!(!host.within(Duration::from_secs(5), |session| *session.state() != State::Waiting));
    device.plug_in();
    host.session.device_appeared(usb_port("/dev/fake0"));
    assert!(host.within(Duration::from_secs(5), Session::is_open));
}

#[test]
fn another_device_at_the_same_path_is_not_taken_for_the_lost_one() {
    let (mut host, device) = Host::open();
    std::thread::sleep(Duration::from_millis(5100));
    device.unplug();
    host.until("waiting", |session| *session.state() == State::Waiting);
    let mut other = usb_port("/dev/fake0");
    if let PortKind::Usb(usb) = &mut other.kind {
        usb.serial_number = Some("B2".into());
    }
    device.plug_in();
    host.session.follow_ports(&[other]);
    assert!(!host.within(Duration::from_secs(4), Session::is_open));
}

#[test]
fn a_session_dropped_while_its_port_opens_leaves_the_port_free() {
    let (mut host, device) = Host::usb();
    device.hold();
    host.session.connect();
    drop(host);
    device.release();
    let end = Instant::now() + Duration::from_millis(500);
    while Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!device.is_open());
}

#[test]
fn a_log_stopped_just_before_quitting_is_whole() {
    for _ in 0..5 {
        let (mut host, device) = Host::open();
        host.session.start_log();
        let path = host.session.log_file().unwrap().to_owned();
        for _ in 0..40 {
            device.send(&b"0123456789abcdef0123456789abcde\r\n".repeat(2000));
        }
        host.session.update(Instant::now());
        host.session.stop_log();
        host.session.shut_down(LIMIT);
        // Here the program would end.
        assert!(std::fs::read_to_string(path).unwrap().contains("--- log stopped"));
    }
}

#[test]
fn two_adapters_of_one_kind_do_not_share_a_log() {
    let connector = Arc::new(FakeConnector::default());
    let folder = TempDir::new().unwrap();
    let store = Arc::new(SettingsStore::open(folder.path().join("settings.json")));
    store.update_preferences(|preferences| {
        preferences.log_folder = Some(folder.path().join("logs"));
        // The time in the name would hide the trouble most of the time.
        preferences.log_file_name = "{device}.log".into();
        preferences.auto_log = true;
    });
    let mut sessions: Vec<_> = ["/dev/fake0", "/dev/fake1"]
        .into_iter()
        .map(|path| {
            let port = usb_port(path);
            let auto_name = auto_name(&port, std::slice::from_ref(&port));
            Session::new(SessionOptions { port, auto_name, store: store.clone(), connector: connector.clone() }, || ())
        })
        .collect();
    for session in &mut sessions {
        session.connect();
        while !session.is_open() {
            session.update(Instant::now());
        }
    }
    assert_ne!(sessions[0].log_file(), sessions[1].log_file());
}

/// What a bootloader says when it has the whole file, in the same packet as its last answer.
fn right_after(protocol: TransferProtocol) {
    let (mut host, device) = Host::open();
    host.session.start_log();
    let log = host.session.log_file().unwrap().to_owned();
    let file = host.folder.path().join("fw.bin");
    std::fs::write(&file, [7; 300]).unwrap();
    let last = b"\x06\r\nProgramming flash\r\n";
    let ymodem = protocol == TransferProtocol::Ymodem;
    let mut ended = false;
    device.answer(move |bytes| match bytes {
        [4] if ymodem => {
            ended = true;
            b"\x06C".to_vec()
        }
        [4] => last.to_vec(),
        [1 | 2, 0, ..] if ended => last.to_vec(),
        [1 | 2, 0, 0xFF, ..] if ymodem => b"\x06C".to_vec(),
        _ => b"\x06".to_vec(),
    });
    host.session.start_transfer(protocol, TransferRequest::Send(vec![file]), TransferOptions::default());
    device.send(b"C");
    host.until("ended", |session| session.transfer().is_some_and(|transfer| !transfer.is_running()));
    host.until_shown("Programming flash");
    // Counted and shown in hex once, when it came.
    let hex: Vec<u8> = host.session.hex().entries().iter().flat_map(|entry| entry.bytes.clone()).collect();
    assert_eq!(String::from_utf8_lossy(&hex).matches("Programming flash").count(), 1);
    host.session.shut_down(LIMIT);
    assert!(std::fs::read_to_string(log).unwrap().contains("Programming flash"));
}

#[test]
fn what_the_device_says_right_after_xmodem_is_shown() {
    right_after(TransferProtocol::Xmodem);
}

#[test]
fn what_the_device_says_right_after_ymodem_is_shown() {
    right_after(TransferProtocol::Ymodem);
}

#[test]
fn a_text_log_has_no_blocks_of_a_transfer() {
    let (mut host, device) = Host::open();
    host.session.start_log();
    let path = host.session.log_file().unwrap().to_owned();
    let folder = host.folder.path().to_owned();
    let request = TransferRequest::Receive { folder };
    host.session.start_transfer(TransferProtocol::Xmodem, request, TransferOptions::default());
    device.send(b"\x01\x01\xfeBINARYFIRMWARE\r\n");
    host.until("received", |session| session.counts().0 > 0);
    host.session.shut_down(LIMIT);
    let log = std::fs::read(path).unwrap();
    assert!(!String::from_utf8_lossy(&log).contains("BINARYFIRMWARE"));
}

#[test]
fn disconnecting_with_a_zmodem_header_unread_starts_no_transfer() {
    let (mut host, device) = Host::open();
    device.send(b"rz\r**\x18B00000000000000\r\x8a\x11");
    host.session.disconnect();
    host.until("ended", |session| session.transfer().is_none_or(|transfer| !transfer.is_running()));
    assert!(host.within(LIMIT, |_| !device.is_open()));
}

#[test]
fn disconnecting_during_a_transfer_tells_the_other_side_to_stop() {
    for _ in 0..20 {
        let (mut host, device) = Host::open();
        let request = TransferRequest::Receive { folder: host.folder.path().to_owned() };
        host.session.start_transfer(TransferProtocol::Zmodem, request, TransferOptions::default());
        host.until("running", |session| session.counts().1 > 0);
        device.take_written();
        host.session.disconnect();
        host.until("ended", |session| session.transfer().is_none_or(|transfer| !transfer.is_running()));
        assert!(host.within(LIMIT, |_| !device.is_open()));
        assert!(device.take_written().contains(&0x18));
    }
}

#[test]
fn a_hidden_error_number_stays_hidden() {
    let (mut host, _device) = Host::open();
    let request = TransferRequest::Send(vec![host.folder.path().join("nothing.bin")]);
    host.session.start_transfer(TransferProtocol::Raw, request, TransferOptions::default());
    host.until_shown("transfer failed");
    assert!(!shown(&host.session).contains("os error"));
}
