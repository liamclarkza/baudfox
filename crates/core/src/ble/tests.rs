//! Connections to a [`FakeDevice`]. No test here may use the real radio: on macOS that asks the user for permission.

use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use btleplug::api::{CharPropFlags, WriteType};
use futures::FutureExt;

use super::cancel::CancelToken;
use super::claims::Claims;
use super::fake::{FakeDevice, FakeSeeker, Trouble};
use super::link::{Limits, Link, WriteError, open, reach};
use super::profiles::{hm10, nordic_uart};
use super::{BleConnection, runtime};
use crate::transport::{EventSink, Transport, TransportError, TransportEvent};

const COMMAND: CharPropFlags = CharPropFlags::WRITE_WITHOUT_RESPONSE;
const REQUEST: CharPropFlags = CharPropFlags::WRITE;

/// Longer than anything here takes, even on a busy computer.
const AGES: Duration = Duration::from_secs(20);
/// Long enough to see that something does not happen.
const A_WHILE: Duration = Duration::from_millis(300);

const LIMITS: Limits = Limits {
    search: Duration::from_millis(100),
    connect: Duration::from_millis(300),
    setup: Duration::from_secs(5),
    disconnect: Duration::from_secs(5),
    check: Duration::from_millis(50),
    acknowledge_every: None,
    busy: Duration::from_secs(5),
    quiet: Duration::from_millis(50),
    last_words: Duration::from_millis(500),
    callback: Duration::from_millis(500),
};

fn block_on<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    runtime().unwrap().spawn(async move { sender.send(future.await) });
    receiver.recv_timeout(AGES).expect("the future did not finish")
}

fn open_with(device: &Arc<FakeDevice>, limits: Limits, sink: EventSink) -> Result<BleConnection, TransportError> {
    open_claimed(&Claims::default(), device, limits, sink)
}

fn open_claimed(
    claims: &Claims,
    device: &Arc<FakeDevice>,
    limits: Limits,
    sink: EventSink,
) -> Result<BleConnection, TransportError> {
    let (claims, device) = (claims.clone(), device.clone());
    block_on(async move {
        let claim = claims.claim("thing").await.expect("the device to be free");
        device.connect().await.unwrap();
        open(device, "Thing", None, sink, limits, claim, &CancelToken::new()).await
    })
}

/// An open connection and what it reports.
fn opened(device: &Arc<FakeDevice>, limits: Limits) -> (Arc<dyn Transport>, mpsc::Receiver<TransportEvent>) {
    let (sender, events) = mpsc::channel();
    let sender = Mutex::new(sender);
    let sink: EventSink = Arc::new(move |event| {
        let _ = sender.lock().unwrap().send(event);
    });
    (open_with(device, limits, sink).expect("a connection").transport, events)
}

fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < AGES, "timed out waiting until {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

/// Starts a blocking write on another thread and waits until it got as far as the device not taking it.
fn stalled_write(
    device: &Arc<FakeDevice>,
    transport: &Arc<dyn Transport>,
    bytes: &'static [u8],
) -> mpsc::Receiver<Result<(), TransportError>> {
    device.accepting.send_replace(false);
    let (sender, result) = mpsc::channel();
    let writer = transport.clone();
    thread::spawn(move || sender.send(writer.write_blocking(bytes, false)));
    wait_until("the write reaches the device", || device.accepting.receiver_count() > 0);
    assert!(result.try_recv().is_err(), "the write returned though the device took nothing");
    result
}

fn data(event: TransportEvent) -> Vec<u8> {
    match event {
        TransportEvent::Data { bytes, .. } => bytes,
        other => panic!("expected data, not {other:?}"),
    }
}

#[test]
fn writes_arrive_in_order_and_in_chunks_that_fit() {
    let device = FakeDevice::new(COMMAND);
    let (transport, _events) = opened(&device, LIMITS);
    let sent: Vec<u8> = (0..5000u32).map(|n| n as u8).collect();
    for part in sent[..4000].chunks(33) {
        transport.write(part);
    }
    transport.write_blocking(&sent[4000..], true).unwrap();
    assert_eq!(device.received(), sent);
    assert!(device.chunks().iter().all(|chunk| chunk.len() <= 20));
    assert!(device.kinds().iter().all(|kind| *kind == WriteType::WithoutResponse));
}

#[test]
fn a_larger_mtu_is_used_as_soon_as_it_is_known() {
    let device = FakeDevice::new(COMMAND);
    let (transport, _events) = opened(&device, LIMITS);
    transport.write_blocking(&[1; 50], false).unwrap();
    device.payload.store(100, SeqCst);
    transport.write_blocking(&[2; 250], false).unwrap();
    let sizes: Vec<_> = device.chunks().iter().map(Vec::len).collect();
    assert_eq!(sizes, [20, 20, 10, 100, 100, 50]);
}

#[test]
fn a_device_that_only_takes_writes_with_response_gets_those() {
    let device = FakeDevice::new(REQUEST);
    let (transport, _events) = opened(&device, LIMITS);
    transport.write_blocking(&[7; 45], false).unwrap();
    assert_eq!(device.kinds(), [WriteType::WithResponse; 3]);
}

#[test]
fn where_the_system_has_no_flow_control_every_few_writes_ask_for_a_response() {
    use WriteType::{WithResponse as Req, WithoutResponse as Cmd};
    let limits = Limits { acknowledge_every: Some(3), ..LIMITS };

    let device = FakeDevice::new(COMMAND | REQUEST);
    let (transport, _events) = opened(&device, limits.clone());
    transport.write_blocking(&[7; 140], false).unwrap();
    assert_eq!(device.kinds(), [Cmd, Cmd, Req, Cmd, Cmd, Req, Cmd]);

    // A device that does not take them is not asked, or not asked again.
    let without = FakeDevice::new(COMMAND);
    let (transport, _events) = opened(&without, limits.clone());
    transport.write_blocking(&[7; 100], false).unwrap();
    assert_eq!(without.kinds(), [Cmd; 5]);

    let dishonest = FakeDevice::new(COMMAND | REQUEST);
    dishonest.responses.lock().unwrap().push_back(WriteError::Unsupported("not permitted".into()));
    let (transport, _events) = opened(&dishonest, limits);
    let sent: Vec<u8> = (0..140).collect();
    transport.write_blocking(&sent, false).unwrap();
    assert_eq!(dishonest.received(), sent);
    assert_eq!(dishonest.kinds(), [Cmd; 7]);
}

#[test]
fn a_response_that_fails_for_another_reason_does_not_send_the_chunk_twice() {
    use WriteType::{WithResponse as Req, WithoutResponse as Cmd};
    let device = FakeDevice::new(COMMAND | REQUEST);
    let (transport, _events) = opened(&device, Limits { acknowledge_every: Some(3), ..LIMITS });
    device.responses.lock().unwrap().push_back(WriteError::Refused("no reply".into()));
    let error = transport.write_blocking(&[1; 100], false).unwrap_err();
    assert!(error.to_string().contains("no reply"), "{error}");
    assert_eq!(device.kinds(), [Cmd; 2], "something was sent after the failure");

    // The device is still asked for responses.
    transport.write_blocking(&[2; 60], false).unwrap();
    assert_eq!(device.kinds()[2..], [Cmd, Cmd, Req]);

    // One that has responded before does support it, whatever it says now.
    device.responses.lock().unwrap().push_back(WriteError::Unsupported("not permitted".into()));
    assert!(transport.write_blocking(&[3; 100], false).is_err());
    transport.write_blocking(&[4; 60], false).unwrap();
    assert_eq!(device.kinds()[5..], [Cmd, Cmd, Cmd, Cmd, Req]);
}

#[test]
fn a_device_without_room_for_a_write_gets_the_same_one_again() {
    let device = FakeDevice::new(COMMAND | REQUEST);
    let (transport, _events) = opened(&device, Limits { acknowledge_every: Some(2), ..LIMITS });
    device.responses.lock().unwrap().extend([WriteError::Busy, WriteError::Busy]);
    let sent: Vec<u8> = (0..60).collect();
    transport.write_blocking(&sent, false).unwrap();
    assert_eq!(device.received(), sent);
    assert_eq!(device.kinds()[1], WriteType::WithResponse);
}

#[test]
fn a_busy_system_is_asked_again_without_losing_anything() {
    let device = FakeDevice::new(COMMAND);
    let (transport, _events) = opened(&device, LIMITS);
    device.busy.store(3, SeqCst);
    let sent: Vec<u8> = (0..60).collect();
    transport.write_blocking(&sent, false).unwrap();
    assert_eq!(device.received(), sent);
}

#[test]
fn a_system_that_stays_busy_makes_the_write_fail() {
    let device = FakeDevice::new(COMMAND);
    let (transport, events) = opened(&device, Limits { busy: Duration::from_millis(100), ..LIMITS });
    device.busy.store(u32::MAX, SeqCst);
    let (sender, result) = mpsc::channel();
    let writer = transport.clone();
    thread::spawn(move || sender.send(writer.write_blocking(b"first", false)));
    let error = result.recv_timeout(AGES).expect("the write to return").unwrap_err();
    assert!(error.to_string().contains("busy"), "{error}");
    device.busy.store(0, SeqCst);
    transport.write_blocking(b"next", false).unwrap();
    assert_eq!(device.received(), b"next");
    assert!(events.try_recv().is_err());
}

#[test]
fn a_refused_write_is_an_error_and_the_connection_goes_on() {
    let device = FakeDevice::new(COMMAND);
    let (transport, events) = opened(&device, LIMITS);
    device.refuses_next.store(true, SeqCst);
    let error = transport.write_blocking(&[1; 50], false).unwrap_err();
    assert!(error.to_string().contains("not permitted"), "{error}");
    transport.write_blocking(b"next", false).unwrap();
    assert_eq!(device.received(), b"next");
    assert!(events.try_recv().is_err());
}

#[test]
fn cancelling_releases_a_stalled_write_and_later_ones_still_work() {
    let device = FakeDevice::new(COMMAND);
    let (transport, _events) = opened(&device, LIMITS);
    let result = stalled_write(&device, &transport, &[1; 100]);
    transport.cancel_pending_writes();
    assert!(result.recv_timeout(AGES).expect("the write to return").is_err());

    transport.write(b"later");
    device.accepting.send_replace(true);
    transport.write_blocking(b" on", false).unwrap();
    // The chunk the system already had cannot be taken back, but nothing else of the cancelled write is sent.
    assert_eq!(device.received(), [&[1; 20][..], b"later on"].concat());
}

#[test]
fn losing_the_device_fails_a_write_under_way_and_is_reported_once() {
    let device = FakeDevice::new(COMMAND);
    let (transport, events) = opened(&device, LIMITS);
    let result = stalled_write(&device, &transport, &[1; 100]);
    device.drop_link();
    let error = result.recv_timeout(AGES).expect("the write to return").unwrap_err();
    assert_eq!(error, TransportError::Other("gone".into()));
    assert_eq!(events.recv_timeout(AGES), Ok(TransportEvent::Closed { reason: "gone".into() }));
    assert!(transport.write_blocking(b"more", false).is_err());
    transport.write(b"more");
    transport.close();
    assert!(events.recv_timeout(A_WHILE).is_err(), "reported again");
    assert_eq!(device.received(), b"");
}

#[test]
fn a_loss_is_noticed_without_being_told() {
    let device = FakeDevice::new(COMMAND);
    let (_transport, events) = opened(&device, LIMITS);
    device.up.store(false, SeqCst);
    assert!(matches!(events.recv_timeout(AGES), Ok(TransportEvent::Closed { .. })));
}

#[test]
fn a_device_the_system_no_longer_knows_counts_as_lost() {
    let device = FakeDevice::new(COMMAND);
    let (_transport, events) = opened(&device, LIMITS);
    device.unreadable.store(u32::MAX, SeqCst);
    assert!(matches!(events.recv_timeout(AGES), Ok(TransportEvent::Closed { .. })));
}

#[test]
fn a_state_that_cannot_be_read_for_a_moment_does_not_end_the_connection() {
    let device = FakeDevice::new(COMMAND);
    let (transport, events) = opened(&device, LIMITS);
    for _ in 0..2 {
        // Twice, so that the doubts of the first time would add up if they were kept.
        device.unreadable.store(2, SeqCst);
        wait_until("the state was read", || device.unreadable.load(SeqCst) == 0);
        let asked = device.asked.load(SeqCst);
        wait_until("the state was read again", || device.asked.load(SeqCst) >= asked + 2);
    }
    transport.write_blocking(b"still here", false).unwrap();
    assert!(events.try_recv().is_err());
}

#[test]
fn a_hint_makes_a_loss_known_before_the_next_check() {
    let device = FakeDevice::new(COMMAND);
    let (_transport, events) = opened(&device, Limits { check: Duration::from_secs(3600), ..LIMITS });
    // The first check is over, so nothing but the hint can tell.
    wait_until("the state was read", || device.asked.load(SeqCst) > 0);
    device.drop_link();
    assert!(matches!(events.recv_timeout(AGES), Ok(TransportEvent::Closed { .. })));
}

#[test]
fn the_device_is_free_for_a_new_connection_when_its_loss_is_reported() {
    let device = FakeDevice::new(COMMAND);
    let claims = Claims::default();
    let (sender, on_closed) = mpsc::channel();
    let sender = Mutex::new(sender);
    let sink: EventSink = {
        let (device, claims) = (device.clone(), claims.clone());
        Arc::new(move |_| {
            let free = claims.claim("thing").now_or_never().is_some_and(|claim| claim.is_ok());
            let _ = sender.lock().unwrap().send((device.disconnects.load(SeqCst), free));
        })
    };
    let connection = open_claimed(&claims, &device, LIMITS, sink).unwrap();
    device.drop_link();
    assert_eq!(on_closed.recv_timeout(AGES), Ok((1, true)));
    drop(connection);
}

#[test]
fn everything_the_device_said_arrives_in_order_before_the_loss() {
    let device = FakeDevice::new(COMMAND);
    let (_transport, events) = opened(&device, LIMITS);
    // All at once, so that they pile up however fast they are taken.
    for n in 0..5000u16 {
        device.notify(&n.to_be_bytes());
    }
    device.notify(b"");
    device.drop_link();
    device.notify(b"last words");
    for n in 0..5000u16 {
        assert_eq!(data(events.recv_timeout(AGES).unwrap()), n.to_be_bytes());
    }
    assert_eq!(data(events.recv_timeout(AGES).unwrap()), b"last words");
    assert!(matches!(events.recv_timeout(AGES), Ok(TransportEvent::Closed { .. })));
}

#[test]
fn what_arrives_some_time_after_the_loss_was_noticed_is_still_passed_on() {
    let device = FakeDevice::new(COMMAND);
    let long = Duration::from_secs(3);
    let (_transport, events) = opened(&device, Limits { quiet: long, last_words: long, ..LIMITS });
    device.drop_link();
    wait_until("the loss was noticed", || device.disconnects.load(SeqCst) == 1);
    thread::sleep(Duration::from_millis(200));
    device.notify(b"last words");
    assert_eq!(data(events.recv_timeout(AGES).unwrap()), b"last words");
    assert!(matches!(events.recv_timeout(AGES), Ok(TransportEvent::Closed { .. })));
}

#[test]
fn a_slow_receiver_does_not_hold_up_sending() {
    let device = FakeDevice::new(COMMAND);
    let (release, held) = mpsc::channel::<()>();
    let held = Mutex::new(held);
    let sink: EventSink = Arc::new(move |_| {
        let _ = held.lock().unwrap().recv();
    });
    let transport = open_with(&device, LIMITS, sink).unwrap().transport;
    device.notify(b"x");
    transport.write_blocking(&[1; 200], false).unwrap();
    assert_eq!(device.received().len(), 200);
    drop(release);
}

#[test]
fn closing_disconnects_first_and_is_not_reported() {
    let device = FakeDevice::new(COMMAND);
    let (transport, events) = opened(&device, LIMITS);
    let result = stalled_write(&device, &transport, &[1; 100]);
    transport.close();
    assert_eq!(device.disconnects.load(SeqCst), 1, "close returned before the device was free");
    assert!(result.recv_timeout(AGES).expect("the write to return").is_err());
    device.notify(b"late");
    transport.close();
    assert!(events.recv_timeout(A_WHILE).is_err());
}

#[test]
fn closing_from_the_event_callback_does_not_hang() {
    let device = FakeDevice::new(COMMAND);
    let slot: Arc<Mutex<Option<Arc<dyn Transport>>>> = Arc::default();
    let (sender, done) = mpsc::channel();
    let sink: EventSink = {
        let (slot, sender) = (slot.clone(), Mutex::new(sender));
        Arc::new(move |_| {
            let transport = slot.lock().unwrap().take();
            if let Some(transport) = transport {
                transport.close();
                let _ = sender.lock().unwrap().send(());
            }
        })
    };
    *slot.lock().unwrap() = Some(open_with(&device, LIMITS, sink).unwrap().transport);
    device.notify(b"bye");
    done.recv_timeout(AGES).expect("close to return");
    assert_eq!(device.disconnects.load(SeqCst), 1);
}

#[test]
fn closing_waits_for_an_event_that_is_being_handled() {
    let device = FakeDevice::new(COMMAND);
    let (entered, has_entered) = mpsc::channel();
    let (release, held) = mpsc::channel::<()>();
    let inside = Mutex::new((entered, held));
    let sink: EventSink = Arc::new(move |_| {
        let (entered, held) = &*inside.lock().unwrap();
        let _ = entered.send(());
        let _ = held.recv();
    });
    let transport = open_with(&device, Limits { callback: AGES, ..LIMITS }, sink).unwrap().transport;
    device.notify(b"x");
    has_entered.recv_timeout(AGES).expect("the event to arrive");

    let (sender, closed) = mpsc::channel();
    thread::spawn(move || {
        transport.close();
        let _ = sender.send(());
    });
    wait_until("the device is disconnected", || device.disconnects.load(SeqCst) == 1);
    assert!(closed.recv_timeout(A_WHILE).is_err(), "close returned while an event was being handled");
    drop(release);
    closed.recv_timeout(AGES).expect("close to return");
}

#[test]
fn dropping_the_connection_disconnects() {
    let device = FakeDevice::new(COMMAND);
    let (transport, events) = opened(&device, LIMITS);
    drop(transport);
    wait_until("the device is disconnected", || device.disconnects.load(SeqCst) == 1);
    assert!(matches!(events.recv_timeout(AGES), Err(mpsc::RecvTimeoutError::Disconnected)));
}

#[test]
fn a_new_connection_survives_late_news_of_the_old_one() {
    let device = FakeDevice::new(COMMAND);
    let (old, _) = opened(&device, LIMITS);
    old.close();
    let (new, events) = opened(&device, LIMITS);
    for _ in 0..5 {
        device.hint();
    }
    drop(old);
    assert!(events.recv_timeout(A_WHILE).is_err(), "the new connection was closed");
    new.write_blocking(b"still here", false).unwrap();
    assert_eq!(device.received(), b"still here");
}

#[test]
fn a_device_without_a_uart_is_an_error_and_is_disconnected() {
    let device = FakeDevice::with_services(Vec::new());
    let result = open_with(&device, LIMITS, Arc::new(|_| {}));
    assert!(matches!(result.err(), Some(TransportError::Unsupported(_))));
    assert_eq!(device.disconnects.load(SeqCst), 1);

    let device = FakeDevice::new(COMMAND);
    let other = device.clone();
    let error = block_on(async move {
        let claim = Claims::default().claim("thing").await.unwrap();
        open(other, "Thing", Some(&hm10()), Arc::new(|_| {}), LIMITS, claim, &CancelToken::new()).await
    })
    .err();
    assert!(error.is_some_and(|error| error.to_string().contains("FFE0")));
}

#[test]
fn the_profile_in_use_is_told() {
    let device = FakeDevice::new(COMMAND);
    let connection = open_with(&device, LIMITS, Arc::new(|_| {})).unwrap();
    assert_eq!((connection.profile, connection.payload), (nordic_uart(), 20));
}

fn reached(seeker: FakeSeeker) -> (Result<Arc<FakeDevice>, TransportError>, usize) {
    block_on(async move {
        let result = reach(&seeker, "Thing", &LIMITS, &CancelToken::new()).await;
        (result, seeker.searches.load(SeqCst))
    })
}

#[test]
fn a_device_the_system_knows_is_connected_without_a_scan() {
    let (result, searches) = reached(FakeSeeker { known: Some(FakeDevice::new(COMMAND)), ..Default::default() });
    assert!(result.is_ok());
    assert_eq!(searches, 0);
}

#[test]
fn a_device_not_seen_in_this_run_is_scanned_for() {
    let (result, _) = reached(FakeSeeker { in_range: Some(FakeDevice::new(COMMAND)), ..Default::default() });
    assert!(result.is_ok());

    let (result, _) = reached(FakeSeeker::default());
    let Err(TransportError::NotFound(text)) = result else { panic!("expected that nothing is found") };
    assert!(text.contains("Thing"), "{text}");
}

#[test]
fn a_device_known_by_outdated_details_is_scanned_for_after_all() {
    let stale = FakeDevice::new(COMMAND);
    stale.trouble.lock().unwrap().push_back(Trouble::Fails("no such device"));
    let (result, _) = reached(FakeSeeker {
        known: Some(stale.clone()),
        in_range: Some(FakeDevice::new(COMMAND)),
        ..Default::default()
    });
    assert!(result.is_ok());
    assert_eq!(stale.disconnects.load(SeqCst), 1);
}

#[test]
fn a_remembered_device_that_is_not_there_comes_with_advice_and_not_with_the_systems_words() {
    let known = FakeDevice::new(COMMAND);
    known.trouble.lock().unwrap().push_back(Trouble::Fails("le-connection-abort-by-local"));
    let (result, searches) = reached(FakeSeeker { known: Some(known), ..Default::default() });
    let Err(TransportError::NotFound(text)) = result else { panic!("expected that nothing is found") };
    assert!(text.contains("“Thing”") && text.contains("switched on and in range"), "{text}");
    assert!(!text.contains("abort"), "{text}");
    assert_eq!(searches, 1);
}

#[test]
fn an_attempt_that_takes_too_long_is_given_up() {
    let device = FakeDevice::new(COMMAND);
    device.trouble.lock().unwrap().push_back(Trouble::Hangs);
    let (result, searches) = reached(FakeSeeker { known: Some(device.clone()), ..Default::default() });
    assert!(matches!(result.err(), Some(TransportError::NotFound(_))));
    assert_eq!(device.disconnects.load(SeqCst), 1, "the system was left trying to connect");
    assert_eq!(searches, 0);
}

/// Limits for attempts that are to end by being cancelled only.
const PATIENT: Limits = Limits { connect: AGES, setup: AGES, ..LIMITS };

/// Does what [`connect`](super::connect) does, with a device that the system knows.
fn start_connecting(
    claims: &Claims,
    device: &Arc<FakeDevice>,
    cancel: &CancelToken,
) -> mpsc::Receiver<Result<BleConnection, TransportError>> {
    let (claims, device, cancel) = (claims.clone(), device.clone(), cancel.clone());
    let (sender, result) = mpsc::channel();
    runtime().unwrap().spawn(async move {
        let connect = async {
            let claim = cancel.unless_cancelled(claims.claim("thing")).await?;
            let claim = claim.map_err(|_| TransportError::Busy("in use".into()))?;
            let seeker = FakeSeeker { known: Some(device), ..Default::default() };
            let link = reach(&seeker, "Thing", &PATIENT, &cancel).await?;
            open(link, "Thing", None, Arc::new(|_| {}), PATIENT, claim, &cancel).await
        };
        let _ = sender.send(connect.await);
    });
    result
}

#[test]
fn a_cancelled_attempt_disconnects_and_does_not_harm_the_one_after_it() {
    for trouble in [Trouble::Hangs, Trouble::HangsLater] {
        let device = FakeDevice::new(COMMAND);
        let claims = Claims::default();
        device.trouble.lock().unwrap().push_back(trouble);
        let cancel = CancelToken::new();
        let first = start_connecting(&claims, &device, &cancel);
        wait_until("the attempt is under way", || device.trouble.lock().unwrap().is_empty());
        let second = start_connecting(&claims, &device, &CancelToken::new());
        assert!(second.recv_timeout(A_WHILE).is_err(), "two attempts at the same device at the same time");

        cancel.cancel();
        let error = first.recv_timeout(AGES).expect("the attempt to end").err();
        assert!(error.is_some_and(|error| error.to_string().contains("cancelled")));
        let connection = second.recv_timeout(AGES).expect("the second attempt to end").expect("a connection");
        assert_eq!(device.disconnects.load(SeqCst), 1);
        connection.transport.write_blocking(b"mine", false).unwrap();
        assert!(device.up.load(SeqCst), "the first attempt disconnected the second");
    }
}

#[test]
fn an_attempt_cancelled_before_it_starts_does_not_touch_the_device() {
    let device = FakeDevice::new(COMMAND);
    let cancel = CancelToken::new();
    cancel.cancel();
    let result = start_connecting(&Claims::default(), &device, &cancel).recv_timeout(AGES).unwrap();
    assert!(result.is_err());
    assert!(!device.up.load(SeqCst));
}

#[test]
fn a_connection_that_nobody_took_does_not_end_the_next_one() {
    let device = FakeDevice::new(COMMAND);
    let claims = Claims::default();
    let abandoned = start_connecting(&claims, &device, &CancelToken::new()).recv_timeout(AGES).unwrap();
    let wanted = start_connecting(&claims, &device, &CancelToken::new());
    drop(abandoned);
    let connection = wanted.recv_timeout(AGES).unwrap().expect("a connection");
    assert_eq!(device.disconnects.load(SeqCst), 1);
    connection.transport.write_blocking(b"mine", false).unwrap();
    assert!(device.up.load(SeqCst));
}

#[test]
fn a_device_that_stays_connected_is_busy_and_free_again_once_closed() {
    let device = FakeDevice::new(COMMAND);
    let claims = Claims::default();
    let connect = || start_connecting(&claims, &device, &CancelToken::new()).recv_timeout(AGES).unwrap();
    let first = connect().expect("a connection");
    assert!(matches!(connect().err(), Some(TransportError::Busy(_))));
    assert_eq!(device.disconnects.load(SeqCst), 0, "the refused attempt disconnected the device");
    first.transport.close();
    assert!(connect().is_ok());
}
