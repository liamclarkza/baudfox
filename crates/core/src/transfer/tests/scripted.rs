//! Devices that do not behave: wrong sizes, lost answers, endless data.

use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::transfer::crc::crc16;

use TransferProtocol::{Xmodem, Ymodem, Zmodem};

const C: u8 = b'C';
const ACK: u8 = 0x06;
const NAK: u8 = 0x15;
const CAN: u8 = 0x18;
const BS: u8 = 0x08;
const EOT: &[u8] = &[0x04];

/// A channel to a device that answers every byte it is sent with what `device` returns, and what it was sent.
fn device(
    time_scale: f64,
    mut device: impl FnMut(u8) -> Vec<u8> + Send + 'static,
) -> (TransferChannel, Arc<Mutex<Vec<u8>>>) {
    packet_device(time_scale, move |packet| packet.iter().flat_map(|&byte| device(byte)).collect())
}

/// The same for a device that answers whole packets.
fn packet_device(
    time_scale: f64,
    device: impl FnMut(&[u8]) -> Vec<u8> + Send + 'static,
) -> (TransferChannel, Arc<Mutex<Vec<u8>>>) {
    let host = Arc::new(OnceLock::<TransferChannel>::new());
    let sent = Arc::new(Mutex::new(Vec::new()));
    let (target, log) = (host.clone(), sent.clone());
    let device = Mutex::new(device);
    let write = move |bytes: &[u8]| {
        log.lock().unwrap().extend(bytes);
        let answer = (device.lock().unwrap())(bytes);
        target.get().unwrap().feed(&answer);
        Ok(())
    };
    let channel = TransferChannel::with_time_scale(write, || {}, time_scale);
    assert!(host.set(channel.clone()).is_ok());
    (channel, sent)
}

/// A device that follows a script: each step is the byte it waits for and what it then sends.
fn script(steps: Vec<(u8, Vec<u8>)>) -> impl FnMut(u8) -> Vec<u8> + Send + 'static {
    let mut steps = steps.into_iter().peekable();
    move |byte| steps.next_if(|(awaited, _)| *awaited == byte).map(|(_, answer)| answer).unwrap_or_default()
}

fn block(number: u8, payload: &[u8]) -> Vec<u8> {
    let size = if payload.len() > 128 { 1024 } else { 128 };
    let mut data = payload.to_vec();
    data.resize(size, 0);
    let mut out = vec![if size == 1024 { 2 } else { 1 }, number, !number];
    out.extend(&data);
    out.extend(crc16(&data).to_be_bytes());
    out
}

fn receive_from(
    protocol: TransferProtocol,
    channel: &TransferChannel,
    limit: u64,
) -> (TransferOutcome, Vec<(String, Vec<u8>)>) {
    let folder = tempfile::tempdir().unwrap();
    let options = TransferOptions::default();
    let outcome =
        guarded(&[channel], || receive_with_limit(protocol, folder.path(), &options, limit, channel, &mut |_| {}));
    let contents = saved_contents(&outcome);
    (outcome, contents)
}

fn too_large(text: &str) -> Result<(), TransferError> {
    Err(TransferError::TooLarge(text.into()))
}

#[test]
fn ymodem_keeps_the_files_before_a_failure() {
    let data = block(1, &[7; 128]);
    let (channel, _) = device(
        1.0,
        script(vec![
            (C, block(0, b"a.bin\x00100")),
            (C, data.clone()),
            (ACK, EOT.into()),
            (NAK, EOT.into()),
            (C, block(0, b"b.bin\x004096")),
            (C, data),
            (ACK, vec![0x18, 0x18]),
        ]),
    );
    let (outcome, contents) = receive_from(Ymodem, &channel, ReceiveBudget::LIMIT);
    assert_eq!(outcome.result, Err(TransferError::RemoteCancelled));
    assert_eq!(contents, [("a.bin".into(), vec![7; 100])]);
    assert_eq!(outcome.bytes, 100);
}

#[test]
fn a_ymodem_sender_that_missed_the_last_answer_gets_it_again() {
    let (channel, sent) = device(
        1.0,
        script(vec![
            (C, block(0, b"a.bin\x003")),
            (C, block(1, b"abc")),
            (ACK, EOT.into()),
            (NAK, EOT.into()),
            // The answer to that EOT was lost, so it comes once more in place of a header.
            (C, EOT.into()),
            (ACK, vec![]),
            (C, block(0, b"")),
        ]),
    );
    let (outcome, contents) = receive_from(Ymodem, &channel, ReceiveBudget::LIMIT);
    assert_eq!(outcome.result, Ok(()));
    assert_eq!(contents, [("a.bin".into(), b"abc".to_vec())]);
    assert!(sent.lock().unwrap().ends_with(&[ACK, C, ACK, C, ACK]));
}

#[test]
fn a_negative_size_is_ignored() {
    let (channel, _) = device(
        1.0,
        script(vec![
            (C, block(0, b"neg.bin\0-12")),
            (C, block(1, &[7; 128])),
            (ACK, EOT.into()),
            (NAK, EOT.into()),
            (C, block(0, b"")),
        ]),
    );
    let (outcome, contents) = receive_from(Ymodem, &channel, ReceiveBudget::LIMIT);
    assert_eq!(outcome.result, Ok(()));
    assert_eq!(contents, [("neg.bin".into(), vec![7; 128])]);
}

#[test]
fn a_huge_declared_size_is_refused_before_any_data() {
    for size in [u64::MAX, i64::MAX as u64, (256 << 20) + 1] {
        let (channel, sent) = device(1.0, script(vec![(C, block(0, format!("huge\0{size}").as_bytes()))]));
        let (outcome, _) = receive_from(Ymodem, &channel, ReceiveBudget::LIMIT);
        assert_eq!(outcome.result, too_large("file exceeds the 256 MB receive limit"));
        assert_eq!(*sent.lock().unwrap(), [&[C], Ymodem.cancel_sequence()].concat());
    }
    assert_eq!(ReceiveBudget::default().check_received(1024, Some(u64::MAX), 1023), Ok(()));
    assert_eq!(ReceiveBudget::default().check_received(256 << 20, None, 0), Ok(()));
}

#[test]
fn a_sender_that_does_not_stop_is_stopped() {
    for (declared, limit, error) in [
        ("10", ReceiveBudget::LIMIT, "file larger than the declared size"),
        ("-12", 20_000, "file exceeds the 20000-byte receive limit"),
        ("", 20_000, "file exceeds the 20000-byte receive limit"),
    ] {
        let mut number = 0u8;
        let header = block(0, format!("liar.bin\0{declared}").as_bytes());
        let (channel, _) = device(1.0, move |byte| match (byte, number) {
            (C, 0) => {
                number = 1;
                header.clone()
            }
            (C | ACK, _) if byte == C || number > 1 => {
                let data = block(number, &[number; 1024]);
                number = number.wrapping_add(1).max(2);
                data
            }
            _ => vec![],
        });
        let (outcome, _) = receive_from(Ymodem, &channel, limit);
        assert_eq!(outcome.result, too_large(error), "{declared:?}");
    }
}

#[test]
fn a_device_that_keeps_printing_does_not_put_off_the_next_request() {
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    // It misses the first request.
    let (channel, _) = device(0.2, move |byte| match byte {
        C if count.fetch_add(1, Ordering::Relaxed) == 1 => block(1, &[0x5A; 128]),
        // It repeats its EOT when that ran into a log line.
        ACK | NAK => EOT.into(),
        _ => vec![],
    });
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let printer = channel.clone();
    let log = thread::spawn(move || {
        while stopped
            .recv_timeout(Duration::from_millis(100))
            .is_err_and(|e| e == std::sync::mpsc::RecvTimeoutError::Timeout)
        {
            printer.feed(b"log\n");
        }
    });
    let (outcome, contents) = receive_from(Xmodem, &channel, ReceiveBudget::LIMIT);
    drop(stop);
    log.join().unwrap();
    assert_eq!(outcome.result, Ok(()));
    assert_eq!(contents[0].1, [0x5A; 128]);
    assert_eq!(requests.load(Ordering::Relaxed), 2);
}

#[test]
fn an_xmodem_sender_is_told_apart_from_ymodem() {
    let (channel, _) = device(1.0, script(vec![(C, block(1, b"data"))]));
    let (outcome, _) = receive_from(Ymodem, &channel, ReceiveBudget::LIMIT);
    assert!(matches!(outcome.result, Err(TransferError::Protocol(_))), "{:?}", outcome.result);
}

#[test]
fn senders_that_repeat_themselves_for_ever_are_stopped() {
    // Old blocks, blocks from nowhere, the same announcement, the start of a header, half blocks, only ends.
    for (protocol, answer) in [
        (Xmodem, block(0, b"again")),
        (Ymodem, block(7, b"x")),
        (Zmodem, b"**\x18B00000000000000\r\n".to_vec()),
        (Zmodem, b"*******".to_vec()),
        (Xmodem, vec![0x01; 40]),
        (Ymodem, vec![0x04]),
    ] {
        let (channel, _) = device(0.002, move |_| answer.clone());
        let (outcome, contents) = receive_from(protocol, &channel, 100_000);
        assert!(outcome.result.is_err() && contents.is_empty(), "{protocol:?}: {:?}", outcome.result);
    }
}

#[test]
fn a_sender_gives_up_on_a_receiver_that_never_accepts() {
    let files = vec![file("a.bin", random_bytes(5000, 1))];
    // Always refuses, always asks from the start, always says ready, has a tiny buffer and then goes silent.
    for (protocol, answer) in [
        (Xmodem, vec![NAK]),
        (Ymodem, vec![C]),
        (Zmodem, b"**\x18B0900000000a87c\r\n".to_vec()),
        (Zmodem, b"**\x18B0100000023be50\r\n".to_vec()),
    ] {
        let mut sent = 0usize;
        let (channel, _) = device(0.002, move |_| {
            sent += 1;
            if sent % 40 == 1 { answer.clone() } else { vec![] }
        });
        let job = TransferJob::Send(files.clone());
        let outcome = guarded(&[&channel], || run(protocol, job, &TransferOptions::default(), &channel, &mut |_| {}));
        assert!(outcome.result.is_err(), "{protocol:?}");
        assert_eq!(outcome.bytes, 0);
    }
}

#[test]
fn a_device_that_resets_once_its_file_is_saved_has_not_failed() {
    let host = Arc::new(OnceLock::<TransferChannel>::new());
    let target = host.clone();
    let answers = Mutex::new(script(vec![(C, block(1, &[7; 128])), (ACK, EOT.into()), (NAK, EOT.into())]));
    let write = move |bytes: &[u8]| {
        let answer = (answers.lock().unwrap())(bytes[0]);
        if answer.is_empty() {
            return Err(crate::transport::TransportError::Other("reset".into()));
        }
        target.get().unwrap().feed(&answer);
        Ok(())
    };
    let channel = TransferChannel::new(write, || {});
    assert!(host.set(channel.clone()).is_ok());
    let (outcome, contents) = receive_from(Xmodem, &channel, ReceiveBudget::LIMIT);
    assert_eq!(outcome.result, Ok(()));
    assert_eq!(contents[0].1, [7; 128]);
}

/// A block of text whose CRC ends in an EOT, with no other byte in it that could start a block.
fn block_that_ends_in_eot(number: u8) -> Vec<u8> {
    let blocks = (0..).map(|n| block(number, format!("{n:0>128}").as_bytes()));
    blocks.into_iter().find(|block| block[132] == EOT[0] && !matches!(block[131], 1 | 2 | 4 | CAN)).unwrap()
}

#[test]
fn a_block_that_lost_its_start_does_not_end_the_file() {
    let ends_in_eot = block_that_ends_in_eot(3);
    // Two cancel characters as data.
    let mut payload = [b'x'; 1024];
    payload[500..502].fill(CAN);
    let holds_cancels = block(3, &payload);
    for third in [ends_in_eot, holds_cancels] {
        let blocks = [block(1, &[b'1'; 128]), block(2, &[b'2'; 128]), third, block(4, &[b'4'; 128])];
        let expected: Vec<u8> = blocks.iter().flat_map(|block| &block[3..block.len() - 2]).copied().collect();
        for protocol in [Xmodem, Ymodem] {
            let mut steps = vec![
                (C, blocks[0].clone()),
                (ACK, blocks[1].clone()),
                (ACK, blocks[2][1..].to_vec()),
                (NAK, blocks[2].clone()),
                (ACK, blocks[3].clone()),
                (ACK, EOT.into()),
                (NAK, EOT.into()),
            ];
            if protocol == Ymodem {
                steps.insert(0, (C, block(0, format!("a.bin\0{}", expected.len()).as_bytes())));
                steps.push((C, block(0, b"")));
            }
            let (channel, _) = device(1.0, script(steps));
            let (outcome, contents) = receive_from(protocol, &channel, ReceiveBudget::LIMIT);
            assert_eq!(outcome.result, Ok(()), "{protocol:?}");
            assert!(contents[0].1 == expected, "{protocol:?}: {} bytes", contents[0].1.len());
        }
    }
}

#[test]
fn a_sender_that_cancels_is_understood() {
    let sequence = Xmodem.cancel_sequence();
    for (what, sent) in [
        ("two characters", vec![CAN, CAN]),
        ("two characters and a message", [&[CAN, CAN], &b"aborted\r\n"[..]].concat()),
        ("two characters after a message", [&b"flash error\r\n"[..], &[CAN, CAN]].concat()),
        ("a sequence between a message and a prompt", [b"flash error\r\n", sequence, b"$ "].concat()),
        ("three and backspaces, then a prompt", [&b"x"[..], &[CAN, CAN, CAN, BS, BS, BS], b"$ "].concat()),
        ("a sequence in the middle of a block", [&block(1, &[b'x'; 128])[..60], sequence].concat()),
    ] {
        for protocol in [Xmodem, Ymodem] {
            let (channel, written) = device(0.05, script(vec![(C, sent.clone())]));
            let (outcome, _) = receive_from(protocol, &channel, ReceiveBudget::LIMIT);
            assert_eq!(outcome.result, Err(TransferError::RemoteCancelled), "{protocol:?}: {what}");
            assert_eq!(*written.lock().unwrap(), [C], "{protocol:?}: {what}");
        }
    }
}

#[test]
fn a_ymodem_file_must_have_the_size_it_declared() {
    let incomplete = || Err(TransferError::Protocol("the sender ended a.bin before it was complete".into()));
    for (declared, blocks, result, saved) in [
        ("100000", 1, incomplete(), None),
        ("1025", 1, incomplete(), None),
        ("1024", 1, Ok(()), Some(1024)),
        ("1", 1, Ok(()), Some(1)),
        // One block more than the file needs, and many.
        ("1", 2, too_large("file larger than the declared size"), None),
        ("10", 7, too_large("file larger than the declared size"), None),
        // A sender that does not know the size.
        ("0", 1, Ok(()), Some(1024)),
        ("", 1, Ok(()), Some(1024)),
        ("0", 0, Ok(()), Some(0)),
        ("1", 0, incomplete(), None),
    ] {
        let mut steps = vec![(C, block(0, format!("a.bin\0{declared}").as_bytes()))];
        for number in 1..=blocks {
            steps.push((if number == 1 { C } else { ACK }, block(number, &[b'x'; 1024])));
        }
        steps.push((if blocks == 0 { C } else { ACK }, EOT.into()));
        steps.extend([(NAK, EOT.into()), (C, block(0, b""))]);
        let (channel, written) = device(1.0, script(steps));
        let (outcome, contents) = receive_from(Ymodem, &channel, ReceiveBudget::LIMIT);
        let context = format!("{declared:?} declared, {blocks} blocks");
        assert_eq!(outcome.result, result, "{context}");
        assert_eq!(contents.first().map(|(_, data)| data.len()), saved, "{context}");
        assert_eq!(written.lock().unwrap().ends_with(Ymodem.cancel_sequence()), result.is_err(), "{context}");
    }
}

#[test]
fn a_cancel_that_comes_while_a_file_is_saved_is_noticed() {
    let (channel, _) = device(
        1.0,
        script(vec![(C, block(0, b"a.bin\x003")), (C, block(1, b"abc")), (ACK, EOT.into()), (NAK, EOT.into())]),
    );
    let late = channel.clone();
    let mut keep = |_| {
        late.feed(&[EOT, EOT, &[CAN, CAN]].concat());
        Ok(())
    };
    let mut ignore = |_: &TransferProgress| {};
    let mut reporter = Reporter::new(&mut ignore);
    let result = xymodem::receive_ymodem(ReceiveBudget::default(), &channel, &mut reporter, &mut keep);
    assert_eq!(result, Err(TransferError::RemoteCancelled));
}

#[test]
fn an_old_answer_does_not_confirm_the_next_block() {
    let mut blocks = Vec::new();
    let order = Arc::new(Mutex::new(Vec::new()));
    let seen = order.clone();
    let (channel, _) = packet_device(0.2, move |packet| match packet {
        [1, number, ..] => {
            blocks.push(*number);
            seen.lock().unwrap().push(*number);
            match (*number, blocks.len()) {
                (1, _) => vec![ACK, ACK],
                // The second block is damaged on its way, and noise doubles the request to repeat it.
                (2, 2) => vec![NAK, NAK],
                _ => vec![ACK],
            }
        }
        _ => vec![ACK],
    });
    channel.feed(&[C]);
    let job = TransferJob::Send(vec![file("fw.bin", [7; 384])]);
    let outcome = guarded(&[&channel], || run(Xmodem, job, &TransferOptions::default(), &channel, &mut |_| {}));
    assert_eq!(outcome.result, Ok(()));
    assert_eq!(*order.lock().unwrap(), [1, 2, 2, 3]);
}

#[test]
fn a_receiver_that_goes_on_asking_gets_the_first_block_again() {
    let requests = Arc::new(AtomicUsize::new(0));
    let requests_at_repeat = Arc::new(AtomicUsize::new(0));
    let (count, at_repeat) = (requests.clone(), requests_at_repeat.clone());
    let mut copies = 0;
    let (channel, _) = packet_device(0.1, move |packet| match packet {
        [1, 1, ..] => {
            copies += 1;
            if copies == 1 {
                return vec![];
            }
            at_repeat.store(count.load(Ordering::Relaxed), Ordering::Relaxed);
            vec![ACK]
        }
        _ => vec![ACK],
    });
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let receiver = channel.clone();
    let asking = thread::spawn(move || {
        loop {
            // Counted first, as the answer can come before this goes on.
            requests.fetch_add(1, Ordering::Relaxed);
            receiver.feed(&[C]);
            // Every three seconds, in the time of the test.
            if stopped.recv_timeout(Duration::from_millis(300)) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                return;
            }
        }
    });
    let job = TransferJob::Send(vec![file("fw.bin", [7; 100])]);
    let outcome = guarded(&[&channel], || run(Xmodem, job, &TransferOptions::default(), &channel, &mut |_| {}));
    drop(stop);
    asking.join().unwrap();
    assert_eq!(outcome.result, Ok(()));
    // Without an answer the block would be repeated only after the time of eight requests.
    let requests = requests_at_repeat.load(Ordering::Relaxed);
    assert!((3..=6).contains(&requests), "{requests}");
}

/// A slow line: bytes leave one by one, and the cancel hook abandons those that have not. Also what has left, and
/// how often the hook was called.
fn slow_line() -> (TransferChannel, Arc<Mutex<Vec<u8>>>, Arc<AtomicUsize>) {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let hooks = Arc::new(AtomicUsize::new(0));
    let (line, releases, hook) = (sent.clone(), hooks.clone(), hooks.clone());
    let channel = TransferChannel::new(
        move |bytes| {
            let before = releases.load(Ordering::SeqCst);
            for &byte in bytes {
                thread::sleep(Duration::from_millis(10));
                if releases.load(Ordering::SeqCst) != before {
                    return Err(crate::transport::TransportError::Other("abandoned".into()));
                }
                line.lock().unwrap().push(byte);
            }
            Ok(())
        },
        move || {
            hook.fetch_add(1, Ordering::SeqCst);
        },
    );
    (channel, sent, hooks)
}

#[test]
fn a_late_cancel_does_not_cut_off_what_is_sent() {
    // The user presses Cancel twice, or just after the transfer has failed by itself.
    for (cancelled, hook_calls) in [(true, 1), (false, 0)] {
        let (channel, sent, hooks) = slow_line();
        if cancelled {
            channel.cancel();
        } else {
            channel.feed(&block(0, b"huge\x00999999999999"));
        }
        let result = thread::scope(|scope| {
            let transfer = scope.spawn(|| receive_from(Ymodem, &channel, ReceiveBudget::LIMIT).0.result);
            let start = std::time::Instant::now();
            while !sent.lock().unwrap().ends_with(&[CAN, CAN]) && start.elapsed() < Duration::from_secs(30) {
                thread::sleep(Duration::from_millis(1));
            }
            channel.cancel();
            transfer.join().unwrap()
        });
        assert_eq!(result == Err(TransferError::Cancelled), cancelled, "{result:?}");
        assert!(sent.lock().unwrap().ends_with(Ymodem.cancel_sequence()), "{:?}", sent.lock().unwrap());
        // The line belongs to the user again.
        channel.cancel();
        assert_eq!(hooks.load(Ordering::SeqCst), hook_calls);
    }
}
