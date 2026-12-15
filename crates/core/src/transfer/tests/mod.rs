//! Whole transfers: between two ends in this process, against scripted devices, and with lrzsz.

mod fuzz;
mod loopback;
mod lrzsz;
mod scripted;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use super::*;
use crate::settings::LineEnding;

/// A small generator, so that every run sees the same data and the same faults.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| self.next() as u8).collect()
    }
}

fn random_bytes(count: usize, seed: u64) -> Vec<u8> {
    Random(seed).bytes(count)
}

fn file(name: &str, data: impl Into<Vec<u8>>) -> TransferFile {
    TransferFile { name: name.into(), data: data.into(), modified: None }
}

fn contents(files: &[TransferFile]) -> Vec<(String, Vec<u8>)> {
    files.iter().map(|file| (file.name.clone(), file.data.clone())).collect()
}

fn saved_contents(outcome: &TransferOutcome) -> Vec<(String, Vec<u8>)> {
    let name = |path: &Path| path.file_name().unwrap().to_string_lossy().into_owned();
    outcome.saved.iter().map(|path| (name(path), fs::read(path).unwrap())).collect()
}

fn folder_contents(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let entries = fs::read_dir(folder).unwrap().map(Result::unwrap);
    entries.map(|entry| (entry.file_name().into_string().unwrap(), fs::read(entry.path()).unwrap())).collect()
}

/// Changes, drops and inserts bytes at random.
struct Faults {
    random: Random,
    /// One byte in this many is hit.
    one_in: usize,
    /// Bytes at the start and number of bytes after them that can be hit.
    skip: usize,
    reach: usize,
    passed: usize,
    hits: usize,
}

impl Faults {
    fn new(seed: u64, one_in: usize, skip: usize, reach: usize) -> Self {
        Self { random: Random(seed), one_in, skip, reach, passed: 0, hits: 0 }
    }

    fn none() -> Self {
        Self::new(0, usize::MAX, 0, 0)
    }

    fn apply(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            self.passed += 1;
            let reached = self.passed > self.skip && self.passed <= self.skip.saturating_add(self.reach);
            if !reached || self.random.below(self.one_in) != 0 {
                out.push(byte);
                continue;
            }
            self.hits += 1;
            match self.random.below(4) {
                0 => {}
                1 => out.extend([byte, self.random.next() as u8]),
                _ => out.push(byte ^ (1 << self.random.below(8))),
            }
        }
        out
    }
}

type Filter = Arc<Mutex<Faults>>;

/// Two channels joined back to back.
struct Link {
    sender: TransferChannel,
    receiver: TransferChannel,
    /// Faults on the way to the receiver and back.
    out: Filter,
    back: Filter,
    /// What the sender wrote.
    recording: Arc<Mutex<Vec<u8>>>,
}

impl Link {
    fn new() -> Self {
        Self::with_faults(1.0, Faults::none(), Faults::none())
    }

    fn with_faults(time_scale: f64, out: Faults, back: Faults) -> Self {
        fn end(
            time_scale: f64,
            filter: &Filter,
            recording: Option<Arc<Mutex<Vec<u8>>>>,
        ) -> (TransferChannel, Arc<OnceLock<TransferChannel>>) {
            let other = Arc::new(OnceLock::<TransferChannel>::new());
            let (filter, target) = (filter.clone(), other.clone());
            let write = move |bytes: &[u8]| {
                if let Some(recording) = &recording {
                    recording.lock().unwrap().extend(bytes);
                }
                let bytes = filter.lock().unwrap().apply(bytes);
                target.get().unwrap().feed(&bytes);
                Ok(())
            };
            (TransferChannel::with_time_scale(write, || {}, time_scale), other)
        }
        let (out, back) = (Arc::new(Mutex::new(out)), Arc::new(Mutex::new(back)));
        let recording = Arc::new(Mutex::new(Vec::new()));
        let (sender, to_receiver) = end(time_scale, &out, Some(recording.clone()));
        let (receiver, to_sender) = end(time_scale, &back, None);
        assert!(to_receiver.set(receiver.clone()).is_ok() && to_sender.set(sender.clone()).is_ok());
        Self { sender, receiver, out, back, recording }
    }

    /// Runs both ends. `watch` sees the progress of the sender.
    fn run(
        &self,
        protocol: TransferProtocol,
        files: &[TransferFile],
        options: &TransferOptions,
        limit: u64,
        watch: impl FnMut(&TransferProgress) + Send,
    ) -> Ended {
        let folder = tempfile::tempdir().unwrap();
        let mut errors = 0;
        let (sent, received) = guarded(&[&self.sender, &self.receiver], || {
            thread::scope(|scope| {
                let mut watch = watch;
                let sender = scope
                    .spawn(move || run(protocol, TransferJob::Send(files.to_vec()), options, &self.sender, &mut watch));
                let received = receive_with_limit(protocol, folder.path(), options, limit, &self.receiver, &mut |p| {
                    errors = p.errors;
                });
                (sender.join().unwrap(), received)
            })
        });
        let contents = saved_contents(&received);
        Ended { sent, received, contents, errors, _folder: folder }
    }

    fn run_simply(&self, protocol: TransferProtocol, files: &[TransferFile]) -> Ended {
        self.run(protocol, files, &TransferOptions::default(), ReceiveBudget::LIMIT, |_| {})
    }
}

struct Ended {
    sent: TransferOutcome,
    received: TransferOutcome,
    contents: Vec<(String, Vec<u8>)>,
    /// Errors the receiver counted.
    errors: u32,
    _folder: tempfile::TempDir,
}

impl Ended {
    #[track_caller]
    fn assert_ok(&self) {
        assert_eq!((&self.sent.result, &self.received.result), (&Ok(()), &Ok(())));
    }
}

/// What `run` does for a receive, with another limit.
fn receive_with_limit(
    protocol: TransferProtocol,
    folder: &Path,
    options: &TransferOptions,
    limit: u64,
    channel: &TransferChannel,
    on_progress: &mut dyn FnMut(&TransferProgress),
) -> TransferOutcome {
    run_with_budget(
        protocol,
        TransferJob::Receive { folder: folder.into() },
        options,
        ReceiveBudget::new(limit),
        channel,
        on_progress,
    )
}

/// Runs `work` and cancels `channels` if it takes far too long, so that a hang fails instead of blocking the run.
fn guarded<T>(channels: &[&TransferChannel], work: impl FnOnce() -> T) -> T {
    let (done, waiting) = std::sync::mpsc::channel::<()>();
    let channels: Vec<_> = channels.iter().map(|&channel| channel.clone()).collect();
    let guard = thread::spawn(move || {
        let timed_out =
            waiting.recv_timeout(Duration::from_secs(120)) == Err(std::sync::mpsc::RecvTimeoutError::Timeout);
        if timed_out {
            channels.iter().for_each(TransferChannel::cancel);
        }
        timed_out
    });
    let result = work();
    drop(done);
    assert!(!guard.join().unwrap(), "the transfer hung");
    result
}

#[test]
fn an_option_from_another_version_does_not_lose_the_others() {
    let json = r#"{
        "text": { "pacing": "somethingNew", "lineEnding": "lf", "encoding": 7 },
        "xmodem1k": true, "xmodemCrc": "maybe", "xmodemReducePadding": null, "ymodem1k": false, "added": 1
    }"#;
    let expected = TransferOptions {
        text: TextSendOptions { line_ending: LineEnding::Lf, ..TextSendOptions::default() },
        xmodem_1k: true,
        ymodem_1k: false,
        ..TransferOptions::default()
    };
    assert_eq!(serde_json::from_str::<TransferOptions>(json).unwrap(), expected);
    assert_eq!(
        serde_json::from_str::<TransferOptions>(r#"{ "text": 3, "xmodemTrimPadding": true }"#).unwrap(),
        TransferOptions { xmodem_trim_padding: true, ..TransferOptions::default() }
    );
}

#[test]
fn options_that_cannot_be_read_become_the_defaults() {
    let defaults = TransferOptions::default();
    let mut json = serde_json::to_value(&defaults).unwrap();
    for value in json["text"].as_object_mut().unwrap().values_mut() {
        *value = "unknown".into();
    }
    let text = json["text"].take();
    for value in json.as_object_mut().unwrap().values_mut() {
        *value = "unknown".into();
    }
    json["text"] = text;
    assert_eq!(serde_json::from_value::<TransferOptions>(json).unwrap(), defaults);
}
