//! Baudfox at both ends.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime};

use super::*;
use crate::settings::{TextEncoding, TextPacing};

use TransferProtocol::{Raw, Text, Xmodem, Ymodem, Zmodem};

#[test]
fn xmodem_pads_the_last_block() {
    let data = random_bytes(3000, 1);
    let ended = Link::new().run_simply(Xmodem, &[file("fw.bin", data.clone())]);
    ended.assert_ok();
    let (name, received) = &ended.contents[0];
    assert!(name.starts_with("xmodem-") && name.ends_with(".bin"), "{name}");
    assert_eq!(received.len(), 3072);
    assert_eq!(received[..3000], data);
    assert!(received[3000..].iter().all(|&byte| byte == 0x1A));
    assert_eq!((ended.sent.bytes, ended.received.bytes), (3000, 3072));
}

#[test]
fn xmodem_options_decide_blocks_and_padding() {
    let data = random_bytes(2100, 2);
    // 1K blocks, long and short ends, checksums, removed padding: the size that arrives.
    for (one_k, reduce, crc, trim, size) in [
        (true, true, true, false, 2176),
        (true, false, true, false, 3072),
        (true, true, false, false, 2176),
        (false, false, false, true, 2100),
    ] {
        let options = TransferOptions {
            xmodem_1k: one_k,
            xmodem_reduce_padding: reduce,
            xmodem_crc: crc,
            xmodem_trim_padding: trim,
            ..TransferOptions::default()
        };
        let link = Link::new();
        let ended = link.run(Xmodem, &[file("fw.bin", data.clone())], &options, ReceiveBudget::LIMIT, |_| {});
        ended.assert_ok();
        assert_eq!(ended.contents[0].1.len(), size, "{options:?}");
        assert_eq!(ended.contents[0].1[..2100], data);
        // Checksums only go with short blocks.
        assert_eq!(link.recording.lock().unwrap()[0], if one_k && crc { 2 } else { 1 });
    }
}

#[test]
fn batches_keep_names_contents_and_times() {
    let modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
    let files = [
        TransferFile { modified, ..file("a.bin", random_bytes(50_000, 3)) },
        file("empty", ""),
        file("größe.txt", "hello\n"),
        file("last.bin", random_bytes(1024, 4)),
    ];
    for protocol in [Ymodem, Zmodem] {
        let ended = Link::new().run_simply(protocol, &files);
        ended.assert_ok();
        assert_eq!(ended.contents, contents(&files));
        assert_eq!(fs::metadata(&ended.received.saved[0]).unwrap().modified().ok(), modified);
        assert_eq!(ended.received.bytes, 51_030);
        assert_eq!(ended.errors, 0);
    }
}

#[test]
fn ymodem_options_still_give_the_right_files() {
    let files = [file("a.bin", random_bytes(700, 5)), file("b.bin", "b")];
    let options = TransferOptions { ymodem_1k: false, ymodem_simplified_header: true, ..TransferOptions::default() };
    let ended = Link::new().run(Ymodem, &files, &options, ReceiveBudget::LIMIT, |_| {});
    ended.assert_ok();
    assert_eq!(ended.contents, contents(&files));
}

#[test]
fn a_batch_of_empty_files_arrives_without_delay() {
    let files: Vec<_> = (0..200).map(|n| file(&format!("empty-{n}"), "")).collect();
    for protocol in [Ymodem, Zmodem] {
        let files = if protocol == Ymodem { &files[..8] } else { &files[..] };
        let start = Instant::now();
        let ended = Link::new().run_simply(protocol, files);
        ended.assert_ok();
        assert_eq!(ended.contents, contents(files));
        assert!(start.elapsed() < Duration::from_secs(30), "{protocol:?} took {:?}", start.elapsed());
    }
}

#[test]
fn zmodem_batches_of_tiny_files_are_not_resent() {
    let files: Vec<_> = (0..60).map(|n| file(&format!("f{n}"), vec![n; usize::from(n % 3)])).collect();
    let link = Link::new();
    let ended = link.run_simply(Zmodem, &files);
    ended.assert_ok();
    assert_eq!(ended.contents, contents(&files));
    // Each file needs an announcement and an end, some data. Repeats would make it far more.
    assert!(link.recording.lock().unwrap().len() < files.len() * 130);
}

/// Transfers over a line that damages data on the way out and answers on the way back, until near the end: an
/// answer lost there cannot be made up for by any of these protocols.
fn over_a_bad_line(protocol: TransferProtocol, files: &[TransferFile], one_in: usize) {
    let total: usize = files.iter().map(|file| file.data.len()).sum();
    for seed in 0..6 {
        let out = Faults::new(seed, one_in, 0, total * 3 / 4);
        // Answers are short; XMODEM's are one byte for each block.
        let back = match protocol {
            Zmodem => Faults::new(seed + 100, 40, 0, 400),
            _ => Faults::new(seed + 100, 12, 1, total / 1500),
        };
        let link = Link::with_faults(0.05, out, back);
        let ended = link.run_simply(protocol, files);
        let (out, back) = (link.out.lock().unwrap().hits, link.back.lock().unwrap().hits);
        assert!(out > 3, "seed {seed}: the line was not bad");
        assert_eq!((&ended.sent.result, &ended.received.result), (&Ok(()), &Ok(())), "seed {seed}, {out} + {back}");
        if protocol == Xmodem {
            assert_eq!(ended.contents[0].1[..total], files[0].data, "seed {seed}");
        } else {
            assert!(ended.contents == contents(files), "seed {seed}: wrong data");
        }
    }
}

#[test]
fn xmodem_recovers_on_a_bad_line() {
    over_a_bad_line(Xmodem, &[file("fw.bin", random_bytes(60_000, 6))], 3000);
}

#[test]
fn ymodem_recovers_on_a_bad_line() {
    let files = [file("a.bin", random_bytes(30_000, 7)), file("b", ""), file("c.bin", random_bytes(30_000, 8))];
    over_a_bad_line(Ymodem, &files, 4000);
}

#[test]
fn zmodem_recovers_on_a_bad_line() {
    let files = [
        file("a.bin", random_bytes(60_000, 9)),
        file("b", ""),
        file("c", ""),
        file("d", "d"),
        file("e.bin", random_bytes(60_000, 10)),
    ];
    over_a_bad_line(Zmodem, &files, 4000);
}

#[test]
fn late_and_repeated_answers_do_not_put_the_two_ends_out_of_step() {
    let single = [file("fw.bin", random_bytes(15_000, 6))];
    let batch: Vec<_> = (0..6).map(|n| file(&format!("{n}.bin"), random_bytes(2500, n))).collect();
    // With these seeds a sender that takes an old answer for a new one loses its place, in one protocol or the
    // other.
    for seed in [138, 154, 254, 328, 423] {
        for (protocol, files, reach) in [(Xmodem, &single[..], 10), (Ymodem, &batch[..], 25)] {
            let out = Faults::new(seed, 2500, 0, 12_000);
            let back = Faults::new(seed + 10_000, 8, 0, reach);
            let ended = Link::with_faults(0.05, out, back).run_simply(protocol, files);
            assert_eq!((&ended.sent.result, &ended.received.result), (&Ok(()), &Ok(())), "{protocol:?}, seed {seed}");
            let intact = match protocol {
                Xmodem => ended.contents[0].1.starts_with(&single[0].data),
                _ => ended.contents == contents(files),
            };
            assert!(intact, "{protocol:?}, seed {seed}: wrong data");
        }
    }
}

#[test]
fn noise_before_the_start_is_skipped() {
    let files = [file("fw.bin", random_bytes(3000, 11))];
    for protocol in [Xmodem, Ymodem, Zmodem] {
        let link = Link::with_faults(0.2, Faults::none(), Faults::none());
        link.receiver.feed(b"\r\nboot> rz\r\nrz waiting to receive.\x01 \x02* **\x18Bxx\x18\x04\r\n");
        link.sender.feed(b"\r\nready for download *\x18A \x18.\r\n");
        let ended = link.run_simply(protocol, &files);
        ended.assert_ok();
        assert_eq!(ended.contents[0].1[..3000], files[0].data);
    }
}

#[test]
fn cancelling_either_side_stops_the_other() {
    let files = [file("a.bin", "first"), file("b.bin", random_bytes(3_000_000, 12))];
    for protocol in [Xmodem, Ymodem, Zmodem] {
        for at_sender in [true, false] {
            let files = if protocol == Xmodem { &files[1..] } else { &files[..] };
            let link = Link::new();
            let target = if at_sender { link.sender.clone() } else { link.receiver.clone() };
            let mut cancelled = None;
            let ended = link.run(protocol, files, &TransferOptions::default(), ReceiveBudget::LIMIT, |progress| {
                if progress.bytes >= 100_000 && cancelled.is_none() {
                    cancelled = Some(Instant::now());
                    target.cancel();
                }
            });
            let took = cancelled.expect("never cancelled").elapsed();
            let context = format!("{protocol:?}, at the sender: {at_sender}");
            let (near, far) = if at_sender { (&ended.sent, &ended.received) } else { (&ended.received, &ended.sent) };
            assert_eq!(near.result, Err(TransferError::Cancelled), "{context}");
            assert_eq!(far.result, Err(TransferError::RemoteCancelled), "{context}");
            assert!(took < Duration::from_secs(15), "{context}: {took:?}");
            // The file that was complete is kept, the other leaves nothing.
            let complete = if protocol == Xmodem { vec![] } else { contents(&files[..1]) };
            assert_eq!(ended.contents, complete, "{context}");
            assert_eq!(folder_contents(ended._folder.path()).len(), complete.len(), "{context}");
        }
    }
}

#[test]
fn a_file_over_the_limit_stops_both_sides() {
    let files = [file("big.bin", random_bytes(20_000, 13))];
    for protocol in [Xmodem, Ymodem, Zmodem] {
        let ended = Link::new().run(protocol, &files, &TransferOptions::default(), 4096, |_| {});
        let error = TransferError::TooLarge("file exceeds the 4096-byte receive limit".into());
        assert_eq!(ended.received.result, Err(error), "{protocol:?}");
        assert_eq!(ended.sent.result, Err(TransferError::RemoteCancelled), "{protocol:?}");
        assert!(ended.contents.is_empty());
    }
}

#[test]
fn a_batch_over_the_limit_keeps_the_files_that_fitted() {
    let error = TransferError::TooLarge("batch exceeds the 20000-byte receive limit".into());
    let large = [file("a.bin", random_bytes(9000, 14)), file("b.bin", random_bytes(9000, 15))];
    // Empty files count as well, or a batch of them would never end.
    let empty: Vec<_> = (10..50).map(|n| file(&format!("e{n}.bin"), "")).collect();
    for protocol in [Ymodem, Zmodem] {
        for (files, kept) in [(&large[..], 1), (&empty[..], 5)] {
            let ended = Link::new().run(protocol, files, &TransferOptions::default(), 20_000, |_| {});
            assert_eq!(ended.received.result, Err(error.clone()), "{protocol:?}");
            assert_eq!(ended.contents, contents(&files[..kept]), "{protocol:?}");
        }
    }
}

#[test]
fn a_lost_device_ends_a_transfer_at_once() {
    for protocol in [Xmodem, Ymodem, Zmodem] {
        for receiving in [true, false] {
            let channel = TransferChannel::new(|_| Ok(()), || {});
            let folder = tempfile::tempdir().unwrap();
            let job = match receiving {
                true => TransferJob::Receive { folder: folder.path().into() },
                false => TransferJob::Send(vec![file("a", "a")]),
            };
            let start = Instant::now();
            let device = channel.clone();
            let unplug = thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                device.disconnect("unplugged");
            });
            let outcome = run(protocol, job, &TransferOptions::default(), &channel, &mut |_| {});
            assert_eq!(outcome.result, Err(TransferError::LinkLost("unplugged".into())));
            assert!(start.elapsed() < Duration::from_secs(5));
            unplug.join().unwrap();
        }
    }
}

#[test]
fn a_file_that_cannot_be_saved_is_not_confirmed() {
    for protocol in [Xmodem, Ymodem, Zmodem] {
        let link = Link::new();
        let parent = tempfile::tempdir().unwrap();
        let folder = parent.path().join("downloads");
        let options = TransferOptions::default();
        let (sent, received) = guarded(&[&link.sender, &link.receiver], || {
            thread::scope(|scope| {
                let sender = scope.spawn(|| {
                    // The folder disappears during the transfer.
                    let files = vec![file("fw.bin", random_bytes(5000, 16))];
                    run(protocol, TransferJob::Send(files), &options, &link.sender, &mut |progress| {
                        if progress.bytes > 0 {
                            let _ = fs::remove_dir(&folder);
                        }
                    })
                });
                let job = TransferJob::Receive { folder: folder.clone() };
                let received = run(protocol, job, &options, &link.receiver, &mut |_| {});
                (sender.join().unwrap(), received)
            })
        });
        assert!(matches!(received.result, Err(TransferError::File(_))), "{:?}", received.result);
        assert_eq!(sent.result, Err(TransferError::RemoteCancelled), "{protocol:?}");
    }
}

#[test]
fn saving_may_take_longer_than_the_sender_waits() {
    const SCALE: f64 = 0.05;
    let files: Vec<_> = (0..3).map(|n| file(&format!("f{n}.bin"), random_bytes(1500, n))).collect();
    let options = TransferOptions::default();
    let link = Link::with_faults(SCALE, Faults::none(), Faults::none());
    let mut kept = Vec::new();
    let (sent, received) = guarded(&[&link.sender, &link.receiver], || {
        thread::scope(|scope| {
            let sender = scope
                .spawn(|| run(Ymodem, TransferJob::Send(files.clone()), &options, &link.sender, &mut |_| {}).result);
            let mut keep = |file: TransferFile| {
                // The sender repeats its EOT after 15 s and again after 30.
                thread::sleep(Duration::from_secs(35).mul_f64(SCALE));
                kept.push(file);
                Ok(())
            };
            let mut ignore = |_: &TransferProgress| {};
            let mut reporter = Reporter::new(&mut ignore);
            let budget = ReceiveBudget::default();
            let received = xymodem::receive_ymodem(budget, &link.receiver, &mut reporter, &mut keep);
            (sender.join().unwrap(), received)
        })
    });
    assert_eq!((sent, received), (Ok(()), Ok(())));
    assert_eq!(contents(&kept), contents(&files));
}

#[test]
fn a_transfer_without_files_is_refused() {
    for protocol in [Text, Raw] {
        let channel = TransferChannel::new(|_| panic!("nothing to write"), || {});
        let outcome = run(protocol, TransferJob::Send(vec![]), &TransferOptions::default(), &channel, &mut |_| {});
        assert!(matches!(outcome.result, Err(TransferError::File(_))));
    }
}

#[test]
fn raw_files_arrive_unchanged() {
    let sent = Arc::new(Mutex::new(Vec::<u8>::new()));
    let sink = sent.clone();
    let channel = TransferChannel::new(
        move |bytes| {
            sink.lock().unwrap().extend(bytes);
            Ok(())
        },
        || {},
    );
    let data = random_bytes(5000, 17);
    let mut last = TransferProgress::default();
    let job = TransferJob::Send(vec![file("a", data.clone()), file("b", "b")]);
    let outcome = run(Raw, job, &TransferOptions::default(), &channel, &mut |progress| last = progress.clone());
    assert_eq!(outcome, TransferOutcome { result: Ok(()), saved: vec![], skipped: vec![], bytes: 5001 });
    assert_eq!(*sent.lock().unwrap(), [&data[..], b"b"].concat());
    assert_eq!((last.file_index, last.file_count, last.bytes, last.fraction()), (1, 2, 1, Some(1.0)));
}

/// What a device was sent, and when.
type Received = Arc<Mutex<Vec<(Instant, Vec<u8>)>>>;

/// A device that answers each line with `answer` a moment after it got it.
fn echoing_device(answer: &'static [u8]) -> (TransferChannel, Received) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let host = Arc::new(OnceLock::<TransferChannel>::new());
    let (device_lines, device_host) = (lines.clone(), host.clone());
    let channel = TransferChannel::new(
        move |bytes| {
            device_lines.lock().unwrap().push((Instant::now(), bytes.to_vec()));
            let host = device_host.get().unwrap().clone();
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(100));
                host.feed(answer);
            });
            Ok(())
        },
        || {},
    );
    assert!(host.set(channel.clone()).is_ok());
    (channel, lines)
}

#[test]
fn text_waits_for_the_echo_of_each_line() {
    let (channel, lines) = echoing_device(b"echo\r\n> ");
    let start = Instant::now();
    let job = TransferJob::Send(vec![file("Paste", "conf t\nhostname r\u{E9}\r\nend")]);
    let options = TransferOptions {
        text: TextSendOptions { encoding: TextEncoding::Latin1, ..TextSendOptions::default() },
        ..TransferOptions::default()
    };
    let mut last = TransferProgress::default();
    let outcome = run(Text, job, &options, &channel, &mut |progress| last = progress.clone());
    assert_eq!(outcome.result, Ok(()));
    let elapsed = start.elapsed();
    let lines = lines.lock().unwrap();
    let sent: Vec<_> = lines.iter().map(|(_, line)| &line[..]).collect();
    assert_eq!(sent, [&b"conf t\r"[..], b"hostname r\xE9\r", b"end\r"]);
    assert!(lines.windows(2).all(|pair| pair[1].0 - pair[0].0 >= Duration::from_millis(100)));
    // An echo came each time, so none of the waits ran out.
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert_eq!((last.bytes, last.total), (3, Some(3)));
}

#[test]
fn text_is_not_fooled_by_what_arrived_before_a_line() {
    let (channel, lines) = echoing_device(b"echo\r\n> ");
    let late = channel.clone();
    let job = TransferJob::Send(vec![file("Paste", "a\nb\nc")]);
    // Called before the first line and after each.
    let outcome = run(Text, job, &TransferOptions::default(), &channel, &mut |_| late.feed(b"earlier\r\n"));
    assert_eq!(outcome.result, Ok(()));
    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 3);
    assert!(lines.windows(2).all(|pair| pair[1].0 - pair[0].0 >= Duration::from_millis(100)));
}

#[test]
fn text_goes_on_when_the_device_does_not_echo() {
    let sent = Arc::new(AtomicBool::new(false));
    let text = |pacing| TransferOptions {
        text: TextSendOptions { line_ending: LineEnding::Crlf, pacing, ..TextSendOptions::default() },
        ..TransferOptions::default()
    };
    for pacing in [TextPacing::WaitForEcho, TextPacing::None] {
        let seen = sent.clone();
        let channel = TransferChannel::with_time_scale(
            move |bytes| {
                seen.fetch_or(bytes == b"b\r\n", Ordering::Relaxed);
                Ok(())
            },
            || {},
            0.05,
        );
        let outcome = run(Text, TransferJob::Send(vec![file("t", "a\nb\n")]), &text(pacing), &channel, &mut |_| {});
        assert_eq!(outcome.result, Ok(()));
        assert!(sent.swap(false, Ordering::Relaxed));
    }
}

#[test]
fn a_file_to_send_is_read_with_its_name_and_time() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("fw.bin");
    fs::write(&path, "data").unwrap();
    let read = TransferFile::read(&path).unwrap();
    assert_eq!((read.name.as_str(), &read.data[..]), ("fw.bin", &b"data"[..]));
    assert_eq!(read.modified, fs::metadata(&path).unwrap().modified().ok());
    assert!(matches!(TransferFile::read(folder.path()), Err(TransferError::File(_))));
    assert!(matches!(TransferFile::read(&folder.path().join("none")), Err(TransferError::File(_))));
}
