//! The real thing over pseudo-terminals, which is what QEMU, Renode, socat and native_sim offer.

use std::ffi::CStr;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use super::holder;
use super::open;
use crate::settings::{DataBits, FlowControl, LineSettings, LineStateOnOpen, Parity, StopBits};
use crate::transport::{EventSink, Transport, TransportError, TransportEvent};

const SOON: Duration = Duration::from_secs(10);

/// The far end of a pseudo-terminal, standing in for the device.
struct Pty {
    master: File,
    path: String,
}

impl Pty {
    fn new() -> Self {
        // `ptsname` returns a buffer that every caller shares.
        static PTSNAME: Mutex<()> = Mutex::new(());
        let _lock = PTSNAME.lock().unwrap();
        // SAFETY: plain calls on a descriptor that is checked first and then owned by `master`.
        unsafe {
            let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(fd >= 0);
            let master = File::from_raw_fd(fd);
            assert_eq!(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC), 0);
            assert_eq!(libc::grantpt(fd), 0);
            assert_eq!(libc::unlockpt(fd), 0);
            let path = CStr::from_ptr(libc::ptsname(fd)).to_str().unwrap().to_owned();
            Self { master, path }
        }
    }

    fn send(&self, bytes: &[u8]) {
        (&self.master).write_all(bytes).unwrap();
    }

    /// What arrives within `limit`, up to `count` bytes.
    fn receive_for(&self, count: usize, limit: Duration) -> Vec<u8> {
        let mut received = Vec::new();
        let mut buffer = [0; 4096];
        let end = Instant::now() + limit;
        while received.len() < count && Instant::now() < end {
            let mut entry = libc::pollfd { fd: self.master.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one entry, which outlives the call.
            if unsafe { libc::poll(&mut entry, 1, 50) } > 0 {
                let room = buffer.len().min(count - received.len());
                match (&self.master).read(&mut buffer[..room]) {
                    Ok(length) if length > 0 => received.extend(&buffer[..length]),
                    // The other side is not open.
                    _ => thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        received
    }

    fn receive(&self, count: usize) -> Vec<u8> {
        self.receive_for(count, SOON)
    }

    fn open(&self) -> (Arc<dyn Transport>, Receiver<TransportEvent>) {
        self.open_with(&LineSettings::default())
    }

    fn open_with(&self, settings: &LineSettings) -> (Arc<dyn Transport>, Receiver<TransportEvent>) {
        let (sink, events) = queue();
        (open(&self.path, settings, sink).unwrap(), events)
    }
}

fn queue() -> (EventSink, Receiver<TransportEvent>) {
    let (sender, events) = channel();
    (Arc::new(move |event| drop(sender.send(event))), events)
}

fn data(events: &Receiver<TransportEvent>, count: usize) -> Vec<u8> {
    let mut received = Vec::new();
    while received.len() < count {
        match events.recv_timeout(SOON) {
            Ok(TransportEvent::Data { bytes, .. }) => received.extend(bytes),
            other => panic!("expected data after {} bytes, got {other:?}", received.len()),
        }
    }
    received
}

/// Bytes that show up any loss, repetition or change of order.
fn pattern(count: usize) -> Vec<u8> {
    (0..count as u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8).collect()
}

/// Starts a write that nothing takes, as under flow control, and returns once it is stuck.
fn stall(port: &Arc<dyn Transport>) -> Receiver<Result<(), TransportError>> {
    let (done, result) = channel();
    let writer = port.clone();
    thread::spawn(move || done.send(writer.write_blocking(&vec![0x55; 4 << 20], false)));
    assert!(result.recv_timeout(Duration::from_millis(500)).is_err(), "the write should be stuck");
    result
}

#[test]
fn every_byte_value_travels_both_ways_unchanged() {
    let pty = Pty::new();
    let (port, events) = pty.open();
    let all: Vec<u8> = (0..=255).collect();
    pty.send(&all);
    assert_eq!(data(&events, 256), all);
    port.write(&all);
    assert_eq!(pty.receive(256), all);
}

#[test]
fn large_transfers_arrive_whole_in_both_directions_at_once() {
    const SIZE: usize = 1 << 20;
    let pty = Pty::new();
    let (port, events) = pty.open();
    let bytes = pattern(SIZE);
    thread::scope(|scope| {
        scope.spawn(|| pty.send(&bytes));
        scope.spawn(|| port.write_blocking(&bytes, false).unwrap());
        let received = scope.spawn(|| pty.receive_for(SIZE, Duration::from_secs(60)));
        assert!(data(&events, SIZE) == bytes, "received");
        assert!(received.join().unwrap() == bytes, "sent");
    });
}

#[test]
fn data_is_delivered_as_it_arrives() {
    let pty = Pty::new();
    let (_port, events) = pty.open();
    let started = Instant::now();
    for _ in 0..50 {
        pty.send(b"x");
        data(&events, 1);
    }
    // Waiting for the next look each time would take 2.5 seconds.
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
}

#[test]
fn a_pty_takes_any_line_settings() {
    let pty = Pty::new();
    let mut settings = LineSettings::default();
    for rate in [1, 300, 74_880, 115_200, 460_800, 921_600, 12_000_000] {
        settings.baud_rate = rate;
        let (port, _events) = pty.open_with(&settings);
        port.write(b"A");
        assert_eq!(pty.receive(1), b"A", "opened at {rate}");
    }

    let (port, events) = pty.open();
    settings = LineSettings {
        baud_rate: 250_000,
        data_bits: DataBits::Five,
        parity: Parity::Odd,
        stop_bits: StopBits::Two,
        flow_control: FlowControl::RtsCts,
        dtr_on_open: LineStateOnOpen::Deassert,
        ..settings
    };
    port.apply(&settings).unwrap();
    port.write(b"B");
    assert_eq!(pty.receive(1), b"B");
    port.close();
    assert!(events.try_iter().next().is_none(), "there are no modem lines to report");
    pty.open_with(&settings);
}

#[test]
fn a_hang_up_is_reported_once() {
    let pty = Pty::new();
    let (port, events) = pty.open();
    drop(pty);
    match events.recv_timeout(SOON) {
        Ok(TransportEvent::Closed { reason }) => assert_eq!(reason, "The device was disconnected."),
        other => panic!("expected the end, got {other:?}"),
    }
    assert!(matches!(port.write_blocking(b"x", false), Err(TransportError::NotFound(_))));
    port.write(b"x");
    port.set_dtr(true);
    port.close();
    assert!(events.recv_timeout(Duration::from_millis(300)).is_err());
}

#[test]
fn closing_releases_a_stuck_write_and_the_device() {
    let pty = Pty::new();
    let (port, events) = pty.open();
    let result = stall(&port);
    let started = Instant::now();
    port.close();
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());
    let (again, _events) = pty.open();
    assert!(result.recv_timeout(SOON).unwrap().is_err());
    port.close();
    assert_eq!(events.try_iter().count(), 0, "a close we asked for is not an event");
    again.close();
}

#[test]
fn bytes_the_driver_has_taken_are_not_lost_by_closing() {
    let pty = Pty::new();
    let (port, _events) = pty.open();
    thread::scope(|scope| {
        let received = scope.spawn(|| pty.receive(7));
        port.write_blocking(b"goodbye", false).unwrap();
        port.close();
        assert_eq!(received.join().unwrap(), b"goodbye");
    });
}

#[test]
fn a_port_can_be_reopened_at_once() {
    let pty = Pty::new();
    for round in 0..20_u8 {
        let (port, events) = pty.open();
        pty.send(&[round]);
        assert_eq!(data(&events, 1), [round]);
        if round % 2 == 0 {
            port.close();
        }
    }
}

#[test]
fn an_event_handler_can_close_the_port_and_open_it_again() {
    let pty = Pty::new();
    let port: Arc<OnceLock<Arc<dyn Transport>>> = Arc::new(OnceLock::new());
    let (handled, result) = channel();
    let (handler_port, path) = (port.clone(), pty.path.clone());
    let sink: EventSink = Arc::new(move |_| {
        handler_port.wait().close();
        let (sink, events) = queue();
        let _ = handled.send((open(&path, &LineSettings::default(), sink), events));
    });
    let _ = port.set(open(&pty.path, &LineSettings::default(), sink).unwrap());
    pty.send(b"x");
    let (again, events) = result.recv_timeout(SOON).unwrap();
    let _again = again.unwrap();
    pty.send(b"y");
    assert_eq!(data(&events, 1), b"y");
    assert!(result.try_recv().is_err(), "the closed port has no more events");
}

#[test]
fn a_port_is_opened_only_once() {
    let pty = Pty::new();
    let (port, _events) = pty.open();
    let error = open(&pty.path, &LineSettings::default(), queue().0).err();
    let expected = format!("{} is already open in this program.", pty.path);
    assert_eq!(error, Some(TransportError::Busy(expected)));
    // The refused attempt has not taken anything away from the first one.
    port.write(b"still here");
    assert_eq!(pty.receive(10), b"still here");
}

#[test]
fn the_program_holding_a_port_is_found() {
    let pty = Pty::new();
    let (port, _events) = pty.open();
    let device = File::options().read(true).write(true).open(&pty.path);
    port.close();
    // The system may already refuse a second open here, in which case there is nothing to look for yet.
    let device = device.or_else(|_| File::options().read(true).write(true).open(&pty.path)).unwrap();
    let mut child = Command::new("sleep").arg("30").stdin(Stdio::from(device)).spawn().unwrap();
    let expected = holder::Holder { pid: child.id(), command: "sleep".to_owned() };
    let started = Instant::now();
    // A program that has just been started still goes by the name of the one that started it for a moment.
    let holders = loop {
        let holders = holder::find(&pty.path);
        if holders.contains(&expected) || started.elapsed() > SOON {
            break holders;
        }
    };
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(holders.contains(&expected), "{holders:?}");
}

#[test]
fn what_cannot_be_opened_is_explained() {
    let dir = tempfile::tempdir().unwrap();
    let error = |path: &str, settings: &LineSettings| open(path, settings, queue().0).err().unwrap();
    let settings = LineSettings::default();

    let missing = dir.path().join("ttyUSB0").to_str().unwrap().to_owned();
    assert!(matches!(error(&missing, &settings), TransportError::NotFound(text) if text.contains(&missing)));
    std::fs::write(&missing, "").unwrap();
    assert!(matches!(error(&missing, &settings), TransportError::Other(text) if text.contains("not a serial port")));

    let pty = Pty::new();
    let zero = LineSettings { baud_rate: 0, ..settings };
    assert!(matches!(error(&pty.path, &zero), TransportError::Unsupported(_)));
    pty.open();
}

#[test]
fn a_link_to_a_pty_opens_like_the_pty() {
    let pty = Pty::new();
    let dir = tempfile::tempdir().unwrap();
    let link = dir.path().join("board");
    std::os::unix::fs::symlink(&pty.path, &link).unwrap();
    let (sink, events) = queue();
    let _port = open(link.to_str().unwrap(), &LineSettings::default(), sink).unwrap();
    pty.send(b"hello");
    assert_eq!(data(&events, 5), b"hello");
}

#[test]
fn characters_and_lines_are_paced() {
    let pty = Pty::new();
    let (port, _events) =
        pty.open_with(&LineSettings { char_delay_ms: 20, line_delay_ms: 100, ..LineSettings::default() });
    let started = Instant::now();
    port.write(b"ab\r\ncd");
    assert!(started.elapsed() < Duration::from_millis(50), "the caller does not wait");
    assert_eq!(pty.receive(6), b"ab\r\ncd");
    // Five delays after characters and one after the line come before the last byte.
    assert!(started.elapsed() >= Duration::from_millis(190), "{:?}", started.elapsed());

    let started = Instant::now();
    port.write_blocking(&[b'x'; 100], false).unwrap();
    assert!(started.elapsed() < Duration::from_secs(1), "not paced");
}

#[test]
fn cancelling_abandons_earlier_writes_and_no_later_ones() {
    let pty = Pty::new();
    let (port, _events) = pty.open();
    let result = stall(&port);
    port.write(b"queued behind it");
    port.cancel_pending_writes();
    assert!(result.recv_timeout(Duration::from_secs(1)).unwrap().is_err());

    port.write(b"after");
    let received = pty.receive_for(usize::MAX, Duration::from_millis(700));
    let rest = received.iter().position(|&byte| byte != 0x55).unwrap();
    assert!(rest > 0);
    assert_eq!(received[rest..], *b"after");
}

#[test]
fn cancelling_cuts_a_long_delay_short() {
    let pty = Pty::new();
    let (port, _events) = pty.open_with(&LineSettings { char_delay_ms: 1_000, ..LineSettings::default() });
    port.write(b"aaaaaaaaaa");
    assert_eq!(pty.receive(1), b"a");
    port.cancel_pending_writes();
    let started = Instant::now();
    port.write_blocking(b"b", false).unwrap();
    assert!(started.elapsed() < Duration::from_millis(700), "{:?}", started.elapsed());
}

#[test]
fn line_control_on_a_pty_does_nothing_and_harms_nothing() {
    let pty = Pty::new();
    let (port, events) = pty.open();
    port.set_dtr(false);
    port.pulse_rts(Duration::from_millis(10));
    port.send_break(Duration::from_millis(10), true);
    port.write_blocking(b"fine", false).unwrap();
    assert_eq!(pty.receive_for(5, Duration::from_millis(500)), b"fine");
    assert_eq!(events.try_iter().count(), 0);
}
