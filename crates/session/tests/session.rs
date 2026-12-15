//! Sessions against made-up devices, and on macOS and Linux over real pseudo-terminals.

mod common;

use std::sync::Arc;
use std::time::Instant;

use baudfox_core::ports::{BleProfile, Port};
use baudfox_core::settings::{LineEnding, SendMode, TextPacing, TimestampMode};
use baudfox_core::transfer::{TransferOptions, TransferProtocol};
use baudfox_core::transport::TransportError;
use baudfox_session::fake::FakeConnector;
use baudfox_session::{Direction, Outcome, Problem, Session, State, TransferRequest};
use baudfox_terminal::{Key, KeyModifiers};
use common::{Host, LIMIT, type_text, usb_port};

#[test]
fn a_device_is_talked_to() {
    let (mut host, device) = Host::open();
    assert!(host.text().contains("Connected to /dev/fake0 at 115200 8N1"), "{}", host.text());
    assert!(host.session.modem().dtr && host.session.modem().rts);

    device.send(b"login: ");
    host.until_shown("login:");
    type_text(&mut host.session, "ls");
    host.session.press(Key::Return, KeyModifiers::default(), false);
    assert_eq!(device.take_written(), b"ls\r");
    assert_eq!(host.session.counts(), (7, 3));
    let hex: Vec<_> = host.session.hex().entries().iter().map(|entry| (entry.direction, entry.bytes.clone())).collect();
    assert_eq!(hex[0], (Direction::Received, b"login: ".to_vec()));
    assert_eq!(hex[1].0, Direction::Sent);

    host.session.disconnect();
    assert_eq!(*host.session.state(), State::Closed);
    assert!(host.text().ends_with("Disconnected"));
    device.send(b"too late");
    host.session.update(Instant::now());
    assert!(!host.text().contains("too late"));
}

#[test]
fn what_cannot_be_sent_is_refused_aloud_and_the_message_goes_once_it_can() {
    let (mut host, device) = Host::usb();
    type_text(&mut host.session, "x");
    assert!(matches!(host.session.problem(), Some(Problem::Refused(_))));
    assert!(host.session.take_sounds().refusal);
    assert!(!host.session.send_line("y"));
    host.session.connect();
    host.until("open", Session::is_open);
    assert_eq!(host.session.problem(), None);
    assert!(host.session.send_line("y"));
    assert_eq!(device.take_written(), b"y\r");
    assert_eq!(host.session.line_history(), ["y"]);
}

#[test]
fn the_send_bar_takes_text_and_hex() {
    let (mut host, device) = Host::open();
    assert!(host.session.send_string("AT\\x01", false, Some(LineEnding::Crlf)).unwrap());
    assert!(host.session.send_string("DE AD", true, None).unwrap());
    assert!(host.session.send_string("zz", true, None).is_err());
    assert_eq!(device.take_written(), b"AT\x01\r\n\xDE\xAD");
    let history: Vec<_> = host.session.send_history().iter().map(|item| (item.text.as_str(), item.hex)).collect();
    assert_eq!(history, [("AT\\x01", false), ("DE AD", true)]);
}

#[test]
fn a_device_that_resets_is_connected_again() {
    let (mut host, device) = Host::open();
    device.send(b"before\r\n");
    device.unplug();
    host.until("waiting", |session| *session.state() == State::Waiting);
    assert!(host.text().contains("before"), "what came before the loss is kept");
    assert!(!host.session.modem().dtr);
    // Back under another name, and not quite ready.
    device.plug_in();
    device.fail_to_open(TransportError::PermissionDenied("Not yet.".into()));
    device.fail_to_open(TransportError::Busy("Not yet.".into()));
    host.session.device_appeared(usb_port("/dev/fake0"));
    host.until("open again", Session::is_open);
    assert_eq!(device.times_opened(), 2);
    device.send(b"after");
    host.until_shown("after");
}

#[test]
fn a_device_that_never_opens_again_is_given_up_on() {
    let (mut host, device) = Host::open();
    device.unplug();
    host.until("waiting", |session| *session.state() == State::Waiting);
    for _ in 0..20 {
        device.fail_to_open(TransportError::Other("It is broken.".into()));
    }
    host.session.device_appeared(usb_port("/dev/fake0"));
    host.until("failed", |session| matches!(session.state(), State::Failed(reason) if reason == "It is broken."));
    assert!(host.text().contains("Reconnect failed"));
    assert_eq!(host.session.next_deadline(), None);
}

#[test]
fn a_lost_device_is_not_waited_for_if_the_user_does_not_want_it() {
    let (mut host, device) = Host::open();
    host.store.update_preferences(|preferences| preferences.auto_reconnect = false);
    device.unplug();
    host.until("failed", |session| matches!(session.state(), State::Failed(_)));
    host.session.device_appeared(usb_port("/dev/fake0"));
    assert_eq!(host.session.next_deadline(), None);
}

#[test]
fn disconnecting_ends_the_wait() {
    let (mut host, device) = Host::open();
    device.unplug();
    host.until("waiting", |session| *session.state() == State::Waiting);
    host.session.toggle_connection();
    assert_eq!(*host.session.state(), State::Closed);
    device.plug_in();
    host.session.device_appeared(usb_port("/dev/fake0"));
    assert_eq!(host.session.next_deadline(), None);
}

#[test]
fn giving_up_while_the_port_opens_leaves_it_free() {
    let (mut host, device) = Host::usb();
    device.hold();
    for _ in 0..5 {
        host.session.connect();
        host.session.disconnect();
    }
    host.session.connect();
    device.release();
    host.until("open", Session::is_open);
    assert!(device.is_open());
    assert_eq!(host.session.problem(), None);
}

#[test]
fn closing_and_opening_at_once_works() {
    let (mut host, device) = Host::open();
    for _ in 0..50 {
        host.session.disconnect();
        host.session.connect();
        host.until("open", Session::is_open);
    }
    assert!(device.is_open());
}

#[test]
fn a_bluetooth_device_is_tried_until_it_is_back_and_its_service_is_remembered() {
    let connector = Arc::new(FakeConnector::default());
    let device = connector.device("ble:aa");
    let mut host = Host::new(Port::bluetooth_le("aa", "Sensor", None), connector);
    host.session.connect();
    host.until("open", Session::is_open);
    assert!(!host.session.supports_line_control());
    let profile: Option<BleProfile> = host.store.ble_devices()[0].profile.clone();
    assert!(profile.is_some());
    host.session.send_break(false);
    assert!(matches!(host.session.problem(), Some(Problem::Refused(why)) if why.contains("Bluetooth")));

    device.fail_to_open(TransportError::NotFound("Out of range.".into()));
    device.unplug();
    device.plug_in();
    host.until("waiting", |session| *session.state() == State::Waiting);
    host.until("open again", Session::is_open);
}

#[test]
fn settings_the_port_rejects_are_not_kept() {
    let (mut host, device) = Host::open();
    device.reject_settings(TransportError::Unsupported("The driver has no such rate.".into()));
    host.session.set_baud_rate(12_345_678);
    assert_eq!(host.session.settings().line.baud_rate, 115_200);
    assert!(matches!(host.session.problem(), Some(Problem::Settings(text)) if text.contains("Still using 115200 8N1")));
    assert_eq!(host.store.settings(host.session.identity()).line.baud_rate, 115_200);
    host.session.set_baud_rate(921_600);
    assert_eq!(host.session.problem(), None);
    assert_eq!(host.store.settings(host.session.identity()).line.baud_rate, 921_600);
}

#[test]
fn timestamps_come_to_lines_already_there() {
    let (mut host, device) = Host::open();
    device.send(b"one\r\ntwo\r\n");
    host.until_shown("two");
    host.session.set_timestamps(TimestampMode::Elapsed);
    let lines: Vec<_> = host.text().lines().map(str::to_owned).collect();
    assert!(lines.iter().any(|line| line.starts_with('[') && line.ends_with("] one")), "{lines:?}");
    assert!(lines.iter().any(|line| line.contains("Connected to")), "{lines:?}");
    host.session.set_timestamps(TimestampMode::Off);
    assert!(host.text().lines().any(|line| line == "one"));
}

#[test]
fn a_notice_in_a_cut_off_sequence_swallows_nothing() {
    for cut in [&b"\x1b]0;title"[..], b"\x1b[3", b"\x1bP", b"\xe2\x82"] {
        let (mut host, device) = Host::open();
        device.send(cut);
        device.unplug();
        host.until("waiting", |session| *session.state() == State::Waiting);
        device.plug_in();
        host.session.device_appeared(usb_port("/dev/fake0"));
        host.until("open again", Session::is_open);
        device.send(b"hello");
        host.until_shown("hello");
        host.session.set_timestamps(TimestampMode::Absolute);
        assert!(host.text().contains("hello"), "replayed after {cut:?}");
    }
}

#[test]
fn the_device_gets_answers_once() {
    let (mut host, device) = Host::open();
    device.send(b"\x1b[6n\x07");
    host.until("answered", |session| session.counts().1 > 0);
    assert!(device.take_written().starts_with(b"\x1b["));
    assert!(host.session.take_sounds().bell);
    host.session.set_timestamps(TimestampMode::Absolute);
    assert_eq!(device.take_written(), b"");
    assert!(!host.session.take_sounds().bell);
}

#[test]
fn local_echo_shows_what_is_sent() {
    let (mut host, _device) = Host::open();
    let mut settings = host.session.settings().clone();
    settings.terminal.local_echo = true;
    settings.terminal.timestamps = TimestampMode::Absolute;
    host.session.update_settings(settings);
    type_text(&mut host.session, "echo");
    assert!(host.text().lines().any(|line| line == "echo"), "{}", host.text());
    host.session.set_timestamps(TimestampMode::Off);
    assert!(host.text().lines().any(|line| line == "echo"), "{}", host.text());
}

#[test]
fn in_line_mode_only_the_line_input_sends() {
    let (mut host, device) = Host::open();
    let mut settings = host.session.settings().clone();
    settings.terminal.send_mode = SendMode::LineBuffered;
    host.session.update_settings(settings);
    type_text(&mut host.session, "x");
    assert_eq!(device.take_written(), b"");
    host.session.send_line("status");
    assert_eq!(device.take_written(), b"status\r");
}

#[test]
fn a_paste_of_several_lines_waits_for_the_echo_if_asked_to() {
    let (mut host, device) = Host::open();
    device.answer(<[u8]>::to_vec);
    let mut settings = host.session.settings().clone();
    settings.terminal.text_pacing = TextPacing::WaitForEcho;
    host.session.update_settings(settings);
    host.session.paste("one\ntwo\nthree\n");
    assert!(host.session.transfer().is_some());
    host.until("sent", |session| session.transfer().is_some_and(|transfer| !transfer.is_running()));
    assert_eq!(device.take_written(), b"one\rtwo\rthree\r");
    assert!(!host.text().contains("Sent"), "a paste is quiet");
    // A single line is just typed.
    host.session.dismiss_transfer();
    host.session.paste("one\n");
    assert!(host.session.transfer().is_none());
}

#[test]
fn the_log_has_the_devices_lines_and_our_notes() {
    let (mut host, device) = Host::open();
    host.session.toggle_log();
    let path = host.session.log_file().unwrap().to_owned();
    device.send(b"boot ok\r\n");
    host.until_shown("boot ok");
    host.session.toggle_log_pause();
    assert!(host.session.log_is_paused());
    device.send(b"secret\r\n");
    host.until_shown("secret");
    host.session.toggle_log_pause();
    host.session.toggle_log();
    host.until_shown("Log saved");
    let log = std::fs::read_to_string(path).unwrap();
    assert!(log.contains("--- log started") && log.contains("\nboot ok\n") && log.contains("--- log stopped"), "{log}");
    assert!(!log.contains("secret"), "{log}");
}

#[test]
fn a_log_that_cannot_be_written_is_reported() {
    let (mut host, _device) = Host::open();
    let file = host.folder.path().join("file");
    std::fs::write(&file, "").unwrap();
    host.store.update_preferences(|preferences| preferences.log_folder = Some(file.join("logs")));
    host.session.start_log();
    assert!(host.session.log_file().is_none());
    assert!(matches!(host.session.problem(), Some(Problem::Log(_))));
}

#[test]
fn shutting_down_finishes_the_log_and_frees_the_port() {
    let (mut host, device) = Host::open();
    host.session.start_log();
    let path = host.session.log_file().unwrap().to_owned();
    device.send(b"last words");
    host.session.shut_down(LIMIT);
    assert!(!device.is_open());
    let log = std::fs::read_to_string(path).unwrap();
    assert!(log.contains("last words") && log.contains("--- log stopped"), "{log}");
}

/// Two sessions whose devices are each other.
fn pair() -> (Host, Host) {
    let (left, left_device) = Host::open();
    let (right, right_device) = Host::open();
    let to_right = right_device.clone();
    let to_left = left_device.clone();
    left_device.answer(move |bytes| {
        to_right.send(bytes);
        Vec::new()
    });
    right_device.answer(move |bytes| {
        to_left.send(bytes);
        Vec::new()
    });
    (left, right)
}

fn ended(session: &Session) -> bool {
    session.transfer().is_some_and(|transfer| !transfer.is_running())
}

#[test]
fn files_go_from_one_session_to_another() {
    for protocol in [TransferProtocol::Xmodem, TransferProtocol::Ymodem, TransferProtocol::Zmodem] {
        let (mut sender, mut receiver) = pair();
        let file = sender.folder.path().join("fw.bin");
        let data: Vec<u8> = (0..20_000_u32).map(|n| (n * 7 % 251) as u8).collect();
        std::fs::write(&file, &data).unwrap();
        let folder = receiver.folder.path().join("got");
        let options = TransferOptions { xmodem_trim_padding: true, ..TransferOptions::default() };
        receiver.session.start_transfer(protocol, TransferRequest::Receive { folder }, options.clone());
        sender.session.start_transfer(protocol, TransferRequest::Send(vec![file]), options);
        // Nothing else may use the line meanwhile.
        if !ended(&sender.session) {
            assert!(!sender.session.send_line("x") || ended(&sender.session));
        }
        sender.until("sent", ended);
        receiver.until("received", ended);
        let transfer = receiver.session.transfer().unwrap();
        assert!(matches!(&transfer.outcome, Some(Outcome::Succeeded(_))), "{protocol:?}: {:?}", transfer.outcome);
        assert_eq!(std::fs::read(&transfer.saved[0]).unwrap(), data, "{protocol:?}");
        assert!(sender.text().contains("Sent fw.bin"), "{}", sender.text());
        assert!(sender.session.problem().is_none());
        // The line is the user's again.
        assert!(sender.session.send_line("done"));
        receiver.until_shown("done");
    }
}

#[test]
fn a_zmodem_sender_is_answered_by_itself() {
    let (mut sender, mut receiver) = pair();
    let file = sender.folder.path().join("fw.bin");
    std::fs::write(&file, b"firmware").unwrap();
    sender.session.start_transfer(
        TransferProtocol::Zmodem,
        TransferRequest::Send(vec![file]),
        TransferOptions::default(),
    );
    receiver.until("started", |session| session.transfer().is_some());
    receiver.until("received", ended);
    sender.until("sent", ended);
    assert_eq!(std::fs::read(receiver.folder.path().join("received/fw.bin")).unwrap(), b"firmware");
}

#[test]
fn a_transfer_ends_with_the_connection() {
    let (mut host, device) = Host::open();
    let folder = host.folder.path().to_owned();
    host.session.start_transfer(
        TransferProtocol::Ymodem,
        TransferRequest::Receive { folder: folder.clone() },
        TransferOptions::default(),
    );
    host.until("running", |session| session.counts().1 > 0);
    device.unplug();
    host.until("ended", ended);
    assert!(matches!(host.session.transfer().unwrap().outcome, Some(Outcome::Failed(_))));
    // It leaves the screen by itself.
    host.until("dismissed", |session| session.transfer().is_none());

    let (mut host, _device) = Host::open();
    host.session.start_transfer(
        TransferProtocol::Ymodem,
        TransferRequest::Receive { folder },
        TransferOptions::default(),
    );
    host.session.cancel_transfer();
    host.until("cancelled", ended);
    assert!(host.session.is_open());
    assert!(host.session.send_line("x"));
}

#[test]
fn a_missing_file_is_reported() {
    let (mut host, _device) = Host::open();
    let request = TransferRequest::Send(vec![host.folder.path().join("nothing.bin")]);
    host.session.start_transfer(TransferProtocol::Raw, request, TransferOptions::default());
    host.until("ended", ended);
    assert!(matches!(host.session.transfer().unwrap().outcome, Some(Outcome::Failed(_))));
}

#[cfg(unix)]
mod over_a_pty {
    use std::ffi::CStr;
    use std::fs::File;
    use std::io::{Read as _, Write as _};
    use std::os::fd::FromRawFd as _;
    use std::time::Duration;

    use baudfox_session::SystemConnector;

    use tempfile::TempDir;

    use super::*;

    fn pty() -> (File, String) {
        // SAFETY: plain calls on a descriptor that is checked first and then owned by the file. No other test calls
        // `ptsname`, whose buffer is shared.
        unsafe {
            let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(fd >= 0);
            let device = File::from_raw_fd(fd);
            assert_eq!(libc::grantpt(fd), 0);
            assert_eq!(libc::unlockpt(fd), 0);
            let path = CStr::from_ptr(libc::ptsname(fd)).to_str().unwrap().to_owned();
            (device, path)
        }
    }

    /// QEMU, socat and the like leave a link that points to a new pty after each start.
    #[test]
    fn a_simulator_behind_a_link_is_talked_to_and_found_again() {
        let folder = TempDir::new().unwrap();
        let link = folder.path().join("board");
        let (mut device, path) = pty();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        let mut host = Host::new(Port::from_path(link.to_str().unwrap()), Arc::new(SystemConnector));
        host.session.connect();
        host.until("open", Session::is_open);
        device.write_all(b"hello from the board\r\n").unwrap();
        host.until_shown("hello from the board");
        type_text(&mut host.session, "hi");
        let mut read = [0; 2];
        device.read_exact(&mut read).unwrap();
        assert_eq!(&read, b"hi");

        // A connection has to last a while before its end is taken for a restart.
        std::thread::sleep(Duration::from_secs(5));
        drop(device);
        host.until("waiting", |session| *session.state() == State::Waiting);
        std::fs::remove_file(&link).unwrap();
        let (mut device, path) = pty();
        std::os::unix::fs::symlink(&path, &link).unwrap();
        host.until("open again", Session::is_open);
        device.write_all(b"back\r\n").unwrap();
        host.until_shown("back");
        host.session.shut_down(LIMIT);
    }
}
