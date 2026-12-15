//! What a pseudo-terminal cannot show, on a made-up device: modem lines, breaks and failures.

use std::collections::VecDeque;

use super::*;
use crate::settings::{FlowControl, Parity, StopBits};

const SOON: Duration = Duration::from_secs(5);

/// A device that writes down what is done to it.
#[derive(Default)]
struct Bench {
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    log: Vec<String>,
    lines: ModemStatus,
    input: VecDeque<Vec<u8>>,
    rejected_rate: Option<u32>,
    modem_fails: bool,
    write_fails: bool,
    break_fails: bool,
    output_is_stuck: bool,
    cannot_discard: bool,
    closing_is_stuck: bool,
    released: bool,
}

struct FakeDevice(Arc<Bench>);

impl Bench {
    fn note(&self, entry: String) {
        lock(&self.state).log.push(entry);
        self.changed.notify_all();
    }

    fn set(&self, change: impl FnOnce(&mut State)) {
        change(&mut lock(&self.state));
        self.changed.notify_all();
    }

    fn wait_until(&self, what: &str, condition: impl Fn(&State) -> bool) -> Vec<String> {
        let (state, timeout) =
            self.changed.wait_timeout_while(lock(&self.state), SOON, |state| !condition(state)).unwrap();
        assert!(!timeout.timed_out(), "never came to {what}: {:?}", state.log);
        state.log.clone()
    }

    fn wait_for_entries(&self, count: usize) -> Vec<String> {
        self.wait_until(&format!("{count} entries"), |state| state.log.len() >= count)
    }
}

impl Device for FakeDevice {
    fn read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        let idle = |state: &mut State| state.input.is_empty();
        let mut state = self.0.changed.wait_timeout_while(lock(&self.0.state), READ_WAIT, idle).unwrap().0;
        let Some(bytes) = state.input.pop_front() else { return Ok(0) };
        buffer[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }

    fn write(&self, bytes: &[u8]) -> io::Result<usize> {
        if lock(&self.0.state).write_fails {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.0.note(format!("write {}", bytes.escape_ascii()));
        Ok(bytes.len())
    }

    fn interrupt(&self) {}

    fn configure(&self, settings: &LineSettings) -> io::Result<()> {
        self.0.note(settings.summary());
        if lock(&self.0.state).rejected_rate == Some(settings.baud_rate) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(())
    }

    fn modem_status(&self) -> io::Result<ModemStatus> {
        let state = lock(&self.0.state);
        if state.modem_fails { Err(io::ErrorKind::Other.into()) } else { Ok(state.lines) }
    }

    fn set_dtr(&self, on: bool) -> io::Result<()> {
        lock(&self.0.state).lines.dtr = on;
        self.0.note(format!("dtr {on}"));
        Ok(())
    }

    fn set_rts(&self, on: bool) -> io::Result<()> {
        lock(&self.0.state).lines.rts = on;
        self.0.note(format!("rts {on}"));
        Ok(())
    }

    fn set_break(&self, on: bool) -> io::Result<()> {
        if lock(&self.0.state).break_fails {
            return Err(io::ErrorKind::Other.into());
        }
        self.0.note(format!("break {on}"));
        Ok(())
    }

    fn output_pending(&self) -> io::Result<bool> {
        Ok(lock(&self.0.state).output_is_stuck)
    }

    fn discard_output(&self) -> io::Result<()> {
        self.0.set(|state| state.output_is_stuck &= state.cannot_discard);
        self.0.note("discard".to_owned());
        Ok(())
    }
}

impl Drop for FakeDevice {
    fn drop(&mut self) {
        let stuck = |state: &mut State| state.closing_is_stuck;
        drop(self.0.changed.wait_while(lock(&self.0.state), stuck).unwrap());
        self.0.set(|state| state.released = true);
    }
}

fn start(prepare: impl FnOnce(&mut State)) -> (Arc<Bench>, Link, Receiver<TransportEvent>) {
    start_with(LineSettings::default(), prepare)
}

fn start_with(
    settings: LineSettings,
    prepare: impl FnOnce(&mut State),
) -> (Arc<Bench>, Link, Receiver<TransportEvent>) {
    let bench = Arc::new(Bench::default());
    bench.set(prepare);
    let (sender, events) = channel();
    let sink: EventSink = Arc::new(move |event| drop(sender.send(event)));
    let link = Link::start(Box::new(FakeDevice(bench.clone())), settings, sink).unwrap();
    (bench, link, events)
}

fn next_modem(events: &Receiver<TransportEvent>) -> ModemStatus {
    match events.recv_timeout(SOON) {
        Ok(TransportEvent::Modem(status)) => status,
        other => panic!("expected the modem lines, got {other:?}"),
    }
}

#[test]
fn modem_lines_are_reported_at_first_and_when_they_change() {
    let (bench, link, events) = start(|state| state.lines.cts = true);
    assert_eq!(next_modem(&events), ModemStatus { cts: true, ..Default::default() });
    assert!(events.recv_timeout(READ_WAIT * 4).is_err(), "nothing changed");

    bench.set(|state| state.lines.dcd = true);
    assert!(next_modem(&events).dcd);
    link.set_dtr(true);
    assert!(next_modem(&events).dtr, "a line we set ourselves is reported as well");
    link.set_rts(true);
    assert!(next_modem(&events).rts);
}

#[test]
fn a_pulse_inverts_the_line_and_puts_it_back() {
    let (bench, link, _events) = start(|state| state.lines.rts = true);
    link.pulse_rts(Duration::from_millis(30));
    link.pulse_dtr(Duration::from_millis(60));
    assert_eq!(bench.wait_for_entries(4), ["rts false", "dtr true", "rts true", "dtr false"]);
}

#[test]
fn a_second_pulse_lengthens_the_first() {
    let (bench, link, _events) = start(|_| ());
    link.pulse_dtr(Duration::from_millis(400));
    link.pulse_dtr(Duration::from_millis(50));
    assert_eq!(bench.wait_for_entries(2), ["dtr true", "dtr false"]);
    thread::sleep(Duration::from_millis(500));
    assert_eq!(bench.wait_for_entries(2).len(), 2);
}

#[test]
fn setting_a_line_ends_its_pulse() {
    let (bench, link, _events) = start(|_| ());
    link.pulse_dtr(Duration::from_millis(100));
    link.set_dtr(true);
    bench.wait_for_entries(2);
    thread::sleep(Duration::from_millis(200));
    assert_eq!(bench.wait_for_entries(2), ["dtr true", "dtr true"]);
}

#[test]
fn a_break_follows_what_was_written_before_it() {
    let (bench, link, _events) = start(|state| state.lines.dtr = true);
    link.write(b"before");
    let started = Instant::now();
    link.send_break(Duration::from_millis(200), false);
    link.write(b"after");
    assert!(started.elapsed() < Duration::from_millis(150), "the caller does not wait");
    assert_eq!(bench.wait_for_entries(4), ["write before", "break true", "break false", "write after"]);
    assert!(started.elapsed() >= Duration::from_millis(200));
}

#[test]
fn a_long_break_holds_dtr_low_and_puts_it_back() {
    let (bench, link, _events) = start(|state| state.lines.dtr = true);
    link.send_break(Duration::from_millis(20), true);
    assert_eq!(bench.wait_for_entries(4), ["dtr false", "break true", "break false", "dtr true"]);

    let (bench, link, _events) = start(|_| ());
    link.send_break(Duration::from_millis(20), true);
    link.write(b"x");
    assert_eq!(bench.wait_for_entries(3), ["break true", "break false", "write x"], "DTR was low already");
}

#[test]
fn dtr_switched_off_during_a_long_break_stays_off() {
    let (bench, link, _events) = start(|state| state.lines.dtr = true);
    link.send_break(Duration::from_millis(600), true);
    bench.wait_for_entries(2);
    link.set_dtr(false);
    link.write(b"x");
    assert_eq!(bench.wait_for_entries(4), ["dtr false", "break true", "break false", "write x"]);
}

#[test]
fn dtr_switched_on_during_a_long_break_comes_on_at_its_end() {
    let (bench, link, _events) = start(|_| ());
    link.send_break(Duration::from_millis(600), true);
    bench.wait_for_entries(1);
    link.pulse_dtr(Duration::from_millis(10));
    link.set_dtr(true);
    assert_eq!(bench.wait_for_entries(3), ["break true", "break false", "dtr true"]);
}

#[test]
fn a_long_break_sees_the_state_of_dtr_set_just_before_it() {
    let (bench, link, _events) = start(|_| ());
    for _ in 0..200 {
        link.set_dtr(true);
        link.set_dtr(false);
        link.send_break(Duration::ZERO, true);
        link.write(b"x");
        let log = bench.wait_for_entries(5);
        assert_eq!(log, ["dtr true", "dtr false", "break true", "break false", "write x"]);
        bench.set(|state| state.log.clear());
    }
}

#[test]
fn a_long_break_ends_a_pulse_of_dtr() {
    let (bench, link, _events) = start(|state| state.lines.dtr = true);
    link.pulse_dtr(Duration::from_secs(3));
    bench.wait_for_entries(1);
    link.send_break(Duration::from_millis(300), true);
    assert_eq!(bench.wait_for_entries(4), ["dtr false", "break true", "break false", "dtr true"]);
}

#[test]
fn closing_ends_a_break() {
    let (bench, link, _events) = start(|_| ());
    link.send_break(Duration::from_secs(10), false);
    bench.wait_for_entries(1);
    let started = Instant::now();
    link.close();
    assert!(started.elapsed() < SOON);
    assert_eq!(bench.wait_until("a release", |state| state.released), ["break true", "break false"]);
}

#[test]
fn a_driver_without_breaks_gets_a_slow_zero_byte() {
    let (bench, link, _events) = start(|state| (state.break_fails, state.rejected_rate) = (true, Some(50)));
    link.send_break(Duration::from_millis(20), false);
    assert_eq!(bench.wait_for_entries(4), ["50 8N1", "75 8N1", r"write \x00", "115200 8N1"]);
}

#[test]
fn rejected_settings_leave_the_line_as_it_was() {
    let (bench, link, _events) = start(|state| state.rejected_rate = Some(250_000));
    let odd =
        LineSettings { baud_rate: 250_000, parity: Parity::Even, stop_bits: StopBits::Two, ..LineSettings::default() };
    assert!(matches!(link.apply(&odd), Err(TransportError::Unsupported(text)) if text.contains("250000 8E2")));
    assert_eq!(bench.wait_for_entries(2), ["250000 8E2", "115200 8N1"]);

    // The old settings are still the current ones, so there is nothing to do for them.
    link.apply(&LineSettings::default()).unwrap();
    link.apply(&LineSettings { baud_rate: 9_600, ..odd }).unwrap();
    assert_eq!(bench.wait_for_entries(3)[2..], ["9600 8E2"]);
}

#[test]
fn new_delays_do_not_disturb_the_line() {
    let (bench, link, _events) = start(|_| ());
    link.apply(&LineSettings { char_delay_ms: 50, line_delay_ms: 7, ..LineSettings::default() }).unwrap();
    let started = Instant::now();
    link.write_blocking(b"abc", true).unwrap();
    assert!(started.elapsed() >= Duration::from_millis(100));
    assert_eq!(bench.wait_for_entries(3), ["write a", "write b", "write c"]);
    link.write_blocking(b"abc", false).unwrap();
    assert_eq!(bench.wait_for_entries(4)[3], "write abc");
}

#[test]
fn a_baud_rate_of_zero_is_refused() {
    let (_bench, link, _events) = start(|_| ());
    let settings = LineSettings { baud_rate: 0, ..LineSettings::default() };
    assert!(matches!(link.apply(&settings), Err(TransportError::Unsupported(_))));
}

#[test]
fn a_failed_write_ends_the_connection_after_the_last_data() {
    let (bench, link, events) = start(|state| {
        state.modem_fails = true;
        state.write_fails = true;
    });
    bench.set(|state| state.input = VecDeque::from([b"last".to_vec(), b"words".to_vec()]));
    assert_eq!(link.write_blocking(b"x", false), Err(TransportError::NotFound(errors::DISCONNECTED.to_owned())));
    for expected in ["last", "words"] {
        let event = events.recv_timeout(SOON).unwrap();
        assert!(matches!(&event, TransportEvent::Data { bytes, .. } if bytes == expected.as_bytes()), "{event:?}");
    }
    let closed = TransportEvent::Closed { reason: errors::DISCONNECTED.to_owned() };
    assert_eq!(events.recv_timeout(SOON), Ok(closed));
    assert!(lock(&bench.state).released, "the device is free by the time the loss is reported");
    assert!(link.write_blocking(b"x", false).is_err());
    assert!(link.apply(&LineSettings::default()).is_err());
    assert!(events.recv_timeout(READ_WAIT * 3).is_err(), "it is reported once");
}

#[test]
fn a_device_whose_modem_lines_stop_answering_is_gone() {
    let (bench, _link, events) = start(|_| ());
    next_modem(&events);
    bench.set(|state| state.modem_fails = true);
    assert!(matches!(events.recv_timeout(SOON), Ok(TransportEvent::Closed { .. })));
}

#[test]
fn a_device_without_modem_lines_stays_connected() {
    let (bench, _link, events) = start(|state| state.modem_fails = true);
    thread::sleep(READ_WAIT * (MODEM_FAILURES + 5));
    bench.set(|state| state.input.push_back(b"x".to_vec()));
    assert!(matches!(events.recv_timeout(SOON), Ok(TransportEvent::Data { .. })));
}

#[test]
fn closing_discards_output_that_does_not_move() {
    let (bench, link, _events) = start(|state| state.output_is_stuck = true);
    link.close();
    assert_eq!(bench.wait_until("a release", |state| state.released), ["discard"]);
}

#[test]
fn closing_lets_output_go_that_the_driver_cannot_discard() {
    let settings = LineSettings { baud_rate: 9_600, flow_control: FlowControl::RtsCts, ..LineSettings::default() };
    let (bench, link, _events) =
        start_with(settings, |state| (state.output_is_stuck, state.cannot_discard) = (true, true));
    link.close();
    let log = bench.wait_until("a release", |state| state.released);
    assert_eq!(log, ["discard", "9600 8N1", "921600 8N1"]);
}

#[test]
fn closing_lifts_flow_control_only_if_it_may_hold_output_in_the_adapter() {
    for (flow_control, cts, lifted) in [
        (FlowControl::None, false, false),
        (FlowControl::RtsCts, true, false),
        (FlowControl::RtsCts, false, true),
        (FlowControl::XonXoff, true, true),
    ] {
        let settings = LineSettings { flow_control, ..LineSettings::default() };
        let (bench, link, _events) = start_with(settings, |state| state.lines.cts = cts);
        link.close();
        let expected: &[&str] = if lifted { &["115200 8N1"] } else { &[] };
        assert_eq!(bench.wait_until("a release", |state| state.released), expected, "{flow_control:?}, CTS {cts}");
    }
}

#[test]
fn closing_does_not_wait_for_ever_for_the_driver() {
    let (bench, link, events) = start(|state| state.closing_is_stuck = true);
    next_modem(&events);
    let started = Instant::now();
    link.close();
    link.close();
    drop(link);
    assert!(started.elapsed() < CLOSE_LIMIT * 3, "{:?}", started.elapsed());
    assert!(!lock(&bench.state).released);
    bench.set(|state| state.closing_is_stuck = false);
    bench.wait_until("a release", |state| state.released);
}

#[test]
fn closing_does_not_wait_for_ever_for_an_event_handler() {
    let bench = Arc::new(Bench::default());
    let (release_handler, handler_released) = channel::<()>();
    let (entered, handler_entered) = channel();
    let handler_released = Mutex::new(handler_released);
    let sink: EventSink = Arc::new(move |_| {
        let _ = entered.send(());
        let _ = lock(&handler_released).recv();
    });
    let link = Link::start(Box::new(FakeDevice(bench.clone())), LineSettings::default(), sink).unwrap();
    handler_entered.recv_timeout(SOON).unwrap();
    // The handler waits for something that happens only after `close`.
    link.close();
    assert!(lock(&bench.state).released);
    drop(release_handler);
}

#[test]
fn delays_fall_after_characters_and_line_endings() {
    let cut = |bytes: &'static [u8], char_delay, line_delay| -> Vec<(&'static [u8], u64)> {
        let (char_delay, line_delay) = (Duration::from_millis(char_delay), Duration::from_millis(line_delay));
        pieces(bytes, char_delay, line_delay).map(|(piece, delay)| (piece, delay.as_millis() as u64)).collect()
    };
    assert_eq!(cut(b"a\r\nb", 0, 0), [(&b"a\r\nb"[..], 0)]);
    assert_eq!(cut(b"a\r\nb\rc\nd", 0, 9), [(&b"a\r\n"[..], 9), (b"b\r", 9), (b"c\n", 9), (b"d", 0)]);
    assert_eq!(cut(b"a\r\nb", 2, 9), [(&b"a"[..], 2), (b"\r", 2), (b"\n", 11), (b"b", 2)]);
    assert_eq!(cut(b"", 2, 9), []);
}
