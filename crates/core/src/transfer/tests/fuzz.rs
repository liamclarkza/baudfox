//! Receivers given rubbish. They may fail, but must neither panic nor hang, and must stay in their folder.

use super::*;

use TransferProtocol::{Xmodem, Ymodem, Zmodem};

const LIMIT: u64 = 60_000;

/// What a well-behaved sender sends, as the material to damage.
fn recording(protocol: TransferProtocol) -> Vec<u8> {
    let files = [file("../a.bin", random_bytes(3000, 1)), file("empty", ""), file("c:\\b.txt", "text\r\n@\r\x18")];
    let link = Link::new();
    link.run_simply(protocol, &files).assert_ok();
    link.recording.lock().unwrap().clone()
}

/// Cuts pieces out of `material`, repeats them, joins them in another order and changes bytes.
fn scramble(material: &[u8], random: &mut Random) -> Vec<u8> {
    let mut out = Vec::new();
    for _ in 0..1 + random.below(12) {
        let start = random.below(material.len());
        let end = (start + 1 + random.below(2000)).min(material.len());
        match random.below(6) {
            0 => {
                let count = random.below(300);
                out.extend(random.bytes(count));
            }
            1 => out.extend(&material[..end]),
            _ => out.extend(&material[start..end]),
        }
    }
    for _ in 0..random.below(8) {
        let at = random.below(out.len());
        out[at] = random.next() as u8;
    }
    out
}

fn survives(protocol: TransferProtocol, channel: &TransferChannel) {
    let parent = tempfile::tempdir().unwrap();
    let folder = parent.path().join("in");
    let options = TransferOptions::default();
    let outcome = guarded(&[channel], || receive_with_limit(protocol, &folder, &options, LIMIT, channel, &mut |_| {}));
    assert_eq!(fs::read_dir(parent.path()).unwrap().count(), 1);
    assert_eq!(folder_contents(&folder).len(), outcome.saved.len());
}

#[test]
fn receivers_survive_scrambled_input() {
    for protocol in [Xmodem, Ymodem, Zmodem] {
        let material = recording(protocol);
        for seed in 0..60 {
            let mut random = Random(seed);
            let channel = TransferChannel::with_time_scale(|_| Ok(()), || {}, 0.0005);
            channel.feed(&scramble(&material, &mut random));
            survives(protocol, &channel);
        }
    }
}

#[test]
fn receivers_survive_a_sender_that_answers_everything_with_rubbish() {
    for protocol in [Xmodem, Ymodem, Zmodem] {
        let material = recording(protocol);
        for seed in 0..20 {
            let host = Arc::new(OnceLock::<TransferChannel>::new());
            let target = host.clone();
            let state = Mutex::new((Random(seed), 0));
            let material = material.clone();
            let write = move |_: &[u8]| {
                let (random, position) = &mut *state.lock().unwrap();
                // Mostly the right thing at about the right time, for ever.
                let answer = if random.below(4) == 0 {
                    scramble(&material, random)
                } else {
                    let end = (*position + 1 + random.below(1200)).min(material.len());
                    let piece = material[*position..end].to_vec();
                    *position = end % material.len();
                    piece
                };
                target.get().unwrap().feed(&answer);
                Ok(())
            };
            let channel = TransferChannel::with_time_scale(write, || {}, 0.0005);
            assert!(host.set(channel.clone()).is_ok());
            survives(protocol, &channel);
        }
    }
}
