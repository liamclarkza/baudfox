//! Transfers with lrzsz, when it is installed.

use std::env;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Instant;

use super::*;
use crate::transport::TransportError;

use TransferProtocol::{Xmodem, Ymodem, Zmodem};

/// Finds "lrz" or "lsz", which some systems install as "rz" and "sz". Prints a note when there is none.
fn tool(name: &str) -> Option<PathBuf> {
    let mut folders: Vec<PathBuf> = env::var_os("LRZSZ_DIR").map(PathBuf::from).into_iter().collect();
    folders.extend(env::var_os("PATH").iter().flat_map(env::split_paths));
    folders.extend(["/opt/homebrew/bin", "/usr/local/bin", "/Applications/Serial.app/Contents/MacOS"].map(Into::into));
    let found =
        folders.iter().flat_map(|folder| [folder.join(name), folder.join(&name[1..])]).find(|path| path.is_file());
    if found.is_none() {
        println!("skipped: {name} not found. Install lrzsz or set LRZSZ_DIR to its folder.");
    }
    found
}

/// A running tool, joined to a channel by pipes.
struct Peer {
    child: Child,
    channel: TransferChannel,
    folder: tempfile::TempDir,
}

impl Peer {
    fn start(tool: PathBuf, arguments: &[&str], folder: tempfile::TempDir, to_tool: Faults, from_tool: Faults) -> Self {
        let mut child = Command::new(tool)
            .args(arguments)
            .current_dir(folder.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let state = Mutex::new((child.stdin.take().unwrap(), to_tool));
        let channel = TransferChannel::new(
            move |bytes| {
                let (pipe, faults) = &mut *state.lock().unwrap();
                let bytes = faults.apply(bytes);
                pipe.write_all(&bytes).map_err(|error| TransportError::Other(error.to_string()))
            },
            || {},
        );
        let mut output = child.stdout.take().unwrap();
        let (target, mut faults) = (channel.clone(), from_tool);
        thread::spawn(move || {
            let mut buffer = [0; 4096];
            while let Ok(count @ 1..) = output.read(&mut buffer) {
                target.feed(&faults.apply(&buffer[..count]));
            }
        });
        Self { child, channel, folder }
    }

    fn exit(&mut self) -> Option<ExitStatus> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            if let Some(status) = self.child.try_wait().unwrap() {
                return Some(status);
            }
            thread::sleep(Duration::from_millis(20));
        }
        None
    }

    #[track_caller]
    fn assert_exits_well(&mut self) {
        let status = self.exit();
        assert!(status.is_some_and(|status| status.success()), "{status:?}");
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn batch() -> Vec<TransferFile> {
    vec![
        file("big.bin", random_bytes(200_000, 1)),
        file("none.txt", ""),
        file("nothing.txt", ""),
        file("note.txt", "note\n"),
        file("k.bin", random_bytes(1024, 2)),
    ]
}

fn as_map(files: &[TransferFile]) -> BTreeMap<String, Vec<u8>> {
    contents(files).into_iter().collect()
}

/// Sends to lrz and returns it once it has ended well.
fn send(
    arguments: &[&str],
    protocol: TransferProtocol,
    files: Vec<TransferFile>,
    options: &TransferOptions,
    faults: (Faults, Faults),
) -> Option<Peer> {
    let mut peer = Peer::start(tool("lrz")?, arguments, tempfile::tempdir().unwrap(), faults.0, faults.1);
    let size = files.iter().map(|file| file.data.len() as u64).sum();
    let outcome =
        guarded(&[&peer.channel], || run(protocol, TransferJob::Send(files), options, &peer.channel, &mut |_| {}));
    assert_eq!(
        outcome,
        TransferOutcome { result: Ok(()), saved: vec![], skipped: vec![], bytes: size },
        "{arguments:?}"
    );
    peer.assert_exits_well();
    Some(peer)
}

/// Receives `files` from lsz and returns what arrived.
fn receive(
    arguments: &[&str],
    protocol: TransferProtocol,
    files: &[TransferFile],
    options: &TransferOptions,
    faults: (Faults, Faults),
) -> Option<Vec<(String, Vec<u8>)>> {
    let source = tempfile::tempdir().unwrap();
    for file in files {
        fs::write(source.path().join(&file.name), &file.data).unwrap();
    }
    let names = files.iter().map(|file| file.name.as_str());
    let arguments: Vec<_> = arguments.iter().copied().chain(names).collect();
    let mut peer = Peer::start(tool("lsz")?, &arguments, source, faults.0, faults.1);
    let folder = tempfile::tempdir().unwrap();
    let outcome = guarded(&[&peer.channel], || {
        run(protocol, TransferJob::Receive { folder: folder.path().into() }, options, &peer.channel, &mut |_| {})
    });
    assert_eq!(outcome.result, Ok(()), "{arguments:?}");
    peer.assert_exits_well();
    Some(saved_contents(&outcome))
}

fn no_faults() -> (Faults, Faults) {
    (Faults::none(), Faults::none())
}

#[test]
fn lrz_receives_xmodem() {
    let data = random_bytes(4000, 3);
    for (arguments, xmodem_1k) in
        [(&["--xmodem", "-c", "-y", "out.bin"], false), (&["--xmodem", "-c", "-y", "out.bin"], true)]
    {
        let options = TransferOptions { xmodem_1k, ..TransferOptions::default() };
        let Some(peer) = send(arguments, Xmodem, vec![file("fw", data.clone())], &options, no_faults()) else { return };
        assert_eq!(fs::read(peer.folder.path().join("out.bin")).unwrap()[..4000], data);
    }
    // Without -c it asks for checksums.
    let arguments = ["--xmodem", "-y", "out.bin"];
    let Some(peer) = send(&arguments, Xmodem, vec![file("fw", data.clone())], &TransferOptions::default(), no_faults())
    else {
        return;
    };
    assert_eq!(fs::read(peer.folder.path().join("out.bin")).unwrap()[..4000], data);
}

#[test]
fn lsz_sends_xmodem() {
    let files = [file("in.bin", random_bytes(3333, 4))];
    for arguments in [&["--xmodem"][..], &["--xmodem", "-k"]] {
        for xmodem_crc in [true, false] {
            let options = TransferOptions { xmodem_crc, ..TransferOptions::default() };
            let Some(received) = receive(arguments, Xmodem, &files, &options, no_faults()) else { return };
            assert_eq!(received[0].1[..3333], files[0].data);
        }
    }
}

#[test]
fn lrz_receives_ymodem() {
    for (ymodem_1k, ymodem_simplified_header) in [(true, false), (false, true)] {
        let options = TransferOptions { ymodem_1k, ymodem_simplified_header, ..TransferOptions::default() };
        let Some(peer) = send(&["--ymodem", "-y"], Ymodem, batch(), &options, no_faults()) else { return };
        assert!(folder_contents(peer.folder.path()) == as_map(&batch()));
    }
}

#[test]
fn lsz_sends_ymodem() {
    for arguments in [&["--ymodem"][..], &["--ymodem", "-k"]] {
        let Some(received) = receive(arguments, Ymodem, &batch(), &TransferOptions::default(), no_faults()) else {
            return;
        };
        assert!(received == contents(&batch()));
    }
}

#[test]
fn lrz_receives_zmodem() {
    // Plain, with every control character escaped, and with a buffer that has to be waited for.
    for arguments in [&["-y"][..], &["-y", "-e"], &["-y", "-w", "4096"]] {
        let Some(peer) = send(arguments, Zmodem, batch(), &TransferOptions::default(), no_faults()) else { return };
        assert!(folder_contents(peer.folder.path()) == as_map(&batch()), "{arguments:?}");
    }
}

#[test]
fn lsz_sends_zmodem() {
    // Plain, all control characters escaped, CRC-16, large pieces, and stopping for answers.
    for arguments in [&[][..], &["-e"], &["-o"], &["-8"], &["-w", "4096"], &["-l", "2048"]] {
        let mut files = batch();
        if arguments == ["-o"] {
            // lsz 0.12.20 crashes on an empty file with CRC-16, with lrz at the other end too.
            files.retain(|file| !file.data.is_empty());
        }
        let Some(received) = receive(arguments, Zmodem, &files, &TransferOptions::default(), no_faults()) else {
            return;
        };
        assert!(received == contents(&files), "{arguments:?}");
    }
}

#[test]
fn lrz_resumes_and_skips_files_it_has() {
    let Some(lrz) = tool("lrz") else { return };
    let files = batch();
    let folder = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("big.bin"), &files[0].data[..70_000]).unwrap();
    let mut peer = Peer::start(lrz, &["-r"], folder, Faults::none(), Faults::none());
    let mut positions = Vec::new();
    let outcome = guarded(&[&peer.channel], || {
        run(Zmodem, TransferJob::Send(files.clone()), &TransferOptions::default(), &peer.channel, &mut |progress| {
            if progress.file_index == 0 && progress.bytes > 0 {
                positions.push(progress.bytes);
            }
        })
    });
    assert_eq!(outcome.result, Ok(()));
    assert_eq!(outcome.skipped, Vec::<String>::new());
    peer.assert_exits_well();
    assert!(folder_contents(peer.folder.path()) == as_map(&files));
    assert!(positions[0] > 60_000, "started at {}", positions[0]);
}

#[test]
fn files_lrz_does_not_overwrite_are_reported() {
    let Some(lrz) = tool("lrz") else { return };
    for (files, status) in [
        (vec![file("fw.bin", "new"), file("more.bin", "more")], "Done, some files skipped"),
        (vec![file("fw.bin", "new")], "Skipped by receiver"),
    ] {
        let folder = tempfile::tempdir().unwrap();
        fs::write(folder.path().join("fw.bin"), "the old firmware").unwrap();
        let mut peer = Peer::start(lrz.clone(), &[], folder, Faults::none(), Faults::none());
        let job = TransferJob::Send(files.clone());
        let mut last = "";
        let outcome = guarded(&[&peer.channel], || {
            run(Zmodem, job, &TransferOptions::default(), &peer.channel, &mut |progress| last = progress.status)
        });
        assert_eq!((outcome.result, last), (Ok(()), status));
        assert_eq!(outcome.skipped, ["fw.bin"]);
        assert_eq!(outcome.bytes, if files.len() > 1 { 4 } else { 0 });
        // lrz reports a skipped file in its exit status too.
        assert!(peer.exit().is_some(), "still running");
        assert_eq!(folder_contents(peer.folder.path())["fw.bin"], b"the old firmware");
    }
}

#[test]
fn zmodem_with_lrzsz_recovers_on_a_bad_line() {
    let files = [file("a.bin", random_bytes(150_000, 5)), file("b.txt", "b\n")];
    for seed in 0..3 {
        // The first bytes hold headers; losing one costs lrzsz ten seconds and shows nothing.
        let faults = || (Faults::new(seed, 30_000, 500, 100_000), Faults::none());
        let Some(peer) = send(&["-y"], Zmodem, files.to_vec(), &TransferOptions::default(), faults()) else { return };
        assert!(folder_contents(peer.folder.path()) == as_map(&files), "seed {seed}");

        let faults = (Faults::none(), Faults::new(seed, 30_000, 500, 100_000));
        let Some(received) = receive(&[], Zmodem, &files, &TransferOptions::default(), faults) else { return };
        assert!(received == contents(&files), "seed {seed}");
    }
}

#[test]
fn lrzsz_ends_when_a_transfer_is_cancelled() {
    let Some(lrz) = tool("lrz") else { return };
    let Some(lsz) = tool("lsz") else { return };
    let data = random_bytes(5_000_000, 6);
    let source = tempfile::tempdir().unwrap();
    fs::write(source.path().join("in.bin"), &data).unwrap();
    let target = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    for (tool, work, job) in [
        (lrz, folder, TransferJob::Send(vec![file("out.bin", data)])),
        (lsz, source, TransferJob::Receive { folder: target.path().into() }),
    ] {
        let arguments: &[&str] = if matches!(job, TransferJob::Send(_)) { &["-y"] } else { &["in.bin"] };
        let mut peer = Peer::start(tool, arguments, work, Faults::none(), Faults::none());
        let cancel = peer.channel.clone();
        let outcome = run(Zmodem, job, &TransferOptions::default(), &peer.channel, &mut |progress| {
            if progress.bytes > 200_000 {
                cancel.cancel();
            }
        });
        assert_eq!(outcome.result, Err(TransferError::Cancelled));
        assert!(peer.exit().is_some(), "still running");
    }
    assert!(folder_contents(target.path()).is_empty());
}
