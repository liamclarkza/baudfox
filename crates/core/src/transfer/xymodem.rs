//! XMODEM (checksum, CRC-16, 1K blocks) and YMODEM (batches with names and sizes).
//!
//! Both send a block and wait for its answer. The receiver keeps the time: it asks again when a block does not
//! come, and the sender repeats only when asked or after a wait longer than the receiver's. If both repeated on
//! their own, a late answer would be taken for the answer to the next block.

use std::time::{Duration, Instant, SystemTime};

use super::crc::crc16;
use super::{Keep, ReceiveBudget, Reporter, TransferChannel, TransferError, TransferFile, TransferOptions};

const SOH: u8 = 0x01;
const STX: u8 = 0x02;
const EOT: u8 = 0x04;
const ACK: u8 = 0x06;
const BS: u8 = 0x08;
const NAK: u8 = 0x15;
const CAN: u8 = 0x18;
const SUB: u8 = 0x1A;
/// Asks for blocks with a CRC.
const START_CRC: u8 = b'C';

const BLOCK: usize = 128;
const BLOCK_1K: usize = 1024;

/// Longest padding of a file whose size is known.
const MAX_PADDING: u64 = BLOCK_1K as u64 - 1;

/// This many cancel characters in a row are no accident, even among data.
const CANCEL_LENGTH: usize = 5;

const MAX_TRIES: u32 = 10;

/// How long a sender waits for the receiver to be started.
const RECEIVER_WAIT: Duration = Duration::from_secs(60);
/// How long a sender waits for the next request of a receiver that is already running.
const REQUEST_WAIT: Duration = Duration::from_secs(30);
/// Longer than a receiver's wait, which is ten seconds by custom, and no multiple of it: after lost answers the
/// two sides must not repeat at the same moment.
const ANSWER_WAIT: Duration = Duration::from_secs(25);
const END_ANSWER_WAIT: Duration = Duration::from_secs(15);
/// Waits without any answer after which the receiver is taken to be gone.
const MAX_SILENCES: u32 = 4;

/// How long a receiver waits for a block before it asks for it again.
const BLOCK_WAIT: Duration = Duration::from_secs(10);
/// How often a receiver asks for the first block, and how many times.
const START_INTERVAL: Duration = Duration::from_secs(3);
const START_TRIES: u32 = 20;
/// Longest gap between the bytes of a block.
const BYTE_WAIT: Duration = Duration::from_secs(1);
/// Silence that means a damaged block has passed.
const QUIET: Duration = Duration::from_millis(200);
/// Silence after an end-of-file byte. If something comes sooner, the rest of it is taken off the line as well.
const END_QUIET: Duration = Duration::from_millis(100);
/// A start request that comes later than this after a block was not sent before the block arrived.
const STALE_REQUEST: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Sum,
    Crc,
}

impl Check {
    fn of(self, data: &[u8]) -> Vec<u8> {
        match self {
            Self::Sum => vec![data.iter().fold(0, |sum: u8, &byte| sum.wrapping_add(byte))],
            Self::Crc => crc16(data).to_be_bytes().to_vec(),
        }
    }

    fn request(self) -> u8 {
        match self {
            Self::Sum => NAK,
            Self::Crc => START_CRC,
        }
    }
}

// MARK: Sending

pub(super) fn send_xmodem(
    file: &TransferFile,
    options: &TransferOptions,
    channel: &TransferChannel,
    reporter: &mut Reporter,
) -> Result<(), TransferError> {
    reporter.begin_file(0, &file.name, Some(file.size()), "Waiting for receiver…");
    let check = wait_for_request(channel, RECEIVER_WAIT, true)?;
    reporter.status(if check == Check::Crc { "Sending (CRC)" } else { "Sending (checksum)" });
    let size = if options.xmodem_1k && check == Check::Crc { BLOCK_1K } else { BLOCK };
    send_data(&file.data, check, size, options.xmodem_reduce_padding, channel, reporter)?;
    send_end(channel)?;
    reporter.completed += file.size();
    Ok(())
}

pub(super) fn send_ymodem(
    files: &[TransferFile],
    options: &TransferOptions,
    channel: &TransferChannel,
    reporter: &mut Reporter,
) -> Result<(), TransferError> {
    let mut bytes_left = files.iter().map(TransferFile::size).sum();
    for (index, file) in files.iter().enumerate() {
        reporter.begin_file(index, &file.name, Some(file.size()), "Waiting for receiver…");
        wait_for_request(channel, RECEIVER_WAIT, false)?;
        let header = if options.ymodem_simplified_header {
            FileInfo::encode_simplified(file)
        } else {
            FileInfo::encode(file, files.len() - index, bytes_left)
        };
        let size = if header.len() > BLOCK { BLOCK_1K } else { BLOCK };
        send_block(&block(0, &header, size, 0, Check::Crc), MAX_TRIES, channel, reporter)?;
        // The receiver asks once more before the data.
        wait_for_request(channel, REQUEST_WAIT, false)?;
        reporter.status("Sending");
        let size = if options.ymodem_1k { BLOCK_1K } else { BLOCK };
        send_data(&file.data, Check::Crc, size, false, channel, reporter)?;
        send_end(channel)?;
        bytes_left -= file.size();
        reporter.completed += file.size();
    }
    reporter.status("Finishing");
    match finish_batch(channel, reporter) {
        // The receiver has confirmed every file, and may have stopped listening.
        Err(TransferError::Timeout(_) | TransferError::TooManyErrors(_) | TransferError::LinkLost(_)) => Ok(()),
        result => result,
    }
}

/// Sends the empty header that ends a batch.
fn finish_batch(channel: &TransferChannel, reporter: &mut Reporter) -> Result<(), TransferError> {
    wait_for_request(channel, REQUEST_WAIT, false)?;
    send_block(&block(0, &[], BLOCK, 0, Check::Crc), 3, channel, reporter)
}

fn block(number: u8, payload: &[u8], size: usize, padding: u8, check: Check) -> Vec<u8> {
    let mut packet = Vec::with_capacity(size + 5);
    packet.extend([if size == BLOCK_1K { STX } else { SOH }, number, !number]);
    packet.extend(payload);
    packet.resize(size + 3, padding);
    let sum = check.of(&packet[3..]);
    packet.extend(sum);
    packet
}

/// Waits for the receiver to ask for the first block. A YMODEM receiver must not ask for checksums.
fn wait_for_request(channel: &TransferChannel, wait: Duration, accept_checksum: bool) -> Result<Check, TransferError> {
    let deadline = channel.deadline(wait);
    let mut cancels = 0;
    let mut checksum_requests = 0;
    while let Some(byte) = channel.read_byte_by(deadline)? {
        match byte {
            START_CRC => return Ok(Check::Crc),
            NAK if accept_checksum => return Ok(Check::Sum),
            NAK => {
                // One can be left over from the file before.
                checksum_requests += 1;
                if checksum_requests >= 3 {
                    return Err(TransferError::Protocol("the YMODEM receiver asked for checksums".into()));
                }
            }
            _ => {}
        }
        count_cancel(byte, &mut cancels)?;
        if Instant::now() >= deadline {
            break;
        }
    }
    Err(TransferError::Timeout("waiting for the receiver to start".into()))
}

fn send_data(
    data: &[u8],
    check: Check,
    size: usize,
    reduce_padding: bool,
    channel: &TransferChannel,
    reporter: &mut Reporter,
) -> Result<(), TransferError> {
    let mut number: u8 = 1;
    let mut sent = 0;
    while sent < data.len() {
        let left = data.len() - sent;
        // Up to seven short blocks hold the rest in less space than a long one.
        let size = if reduce_padding && left <= BLOCK_1K - BLOCK { BLOCK } else { size };
        let end = sent + left.min(size);
        send_block(&block(number, &data[sent..end], size, SUB, check), MAX_TRIES, channel, reporter)?;
        sent = end;
        number = number.wrapping_add(1);
        reporter.at(sent);
    }
    Ok(())
}

/// Sends a block until the receiver confirms it.
fn send_block(
    packet: &[u8],
    tries: u32,
    channel: &TransferChannel,
    reporter: &mut Reporter,
) -> Result<(), TransferError> {
    let mut silences = 0;
    for _ in 0..tries {
        // An answer that is already there would be taken for the one to this copy. That includes a second request
        // to repeat: two copies would get two answers, and the later one would confirm the next block.
        skip_old_input(channel)?;
        channel.write(packet)?;
        match wait_for_answer(channel)? {
            Answer::Confirmed => return Ok(()),
            Answer::Repeat => {}
            Answer::Silence => silences += 1,
        }
        reporter.error();
        if silences >= MAX_SILENCES {
            break;
        }
    }
    Err(TransferError::TooManyErrors(format!("block {} not acknowledged", packet[1])))
}

/// Takes off the line what has arrived so far, except that a cancel among it counts.
fn skip_old_input(channel: &TransferChannel) -> Result<(), TransferError> {
    let mut cancels = 0;
    while channel.has_input()
        && let Some(byte) = channel.read_byte(Duration::ZERO)?
    {
        count_cancel(byte, &mut cancels)?;
    }
    Ok(())
}

/// What a receiver says about a block.
enum Answer {
    Confirmed,
    Repeat,
    Silence,
}

fn wait_for_answer(channel: &TransferChannel) -> Result<Answer, TransferError> {
    let fresh = channel.deadline(STALE_REQUEST);
    let deadline = channel.deadline(ANSWER_WAIT);
    let mut cancels = 0;
    let mut requests = 0;
    while let Some(byte) = channel.read_byte_by(deadline)? {
        let now = Instant::now();
        match byte {
            ACK => return Ok(Answer::Confirmed),
            NAK => return Ok(Answer::Repeat),
            // A receiver that goes on asking for the first block has not seen it.
            START_CRC if now >= fresh => {
                requests += 1;
                if requests >= 2 {
                    return Ok(Answer::Repeat);
                }
            }
            _ => {}
        }
        count_cancel(byte, &mut cancels)?;
        if now >= deadline {
            break;
        }
    }
    Ok(Answer::Silence)
}

/// Ends a file. Receivers usually refuse the first EOT to make sure that it is not noise.
fn send_end(channel: &TransferChannel) -> Result<(), TransferError> {
    let mut silences = 0;
    'tries: for _ in 0..MAX_TRIES {
        channel.write(&[EOT])?;
        let deadline = channel.deadline(END_ANSWER_WAIT);
        let mut cancels = 0;
        while let Some(byte) = channel.read_byte_by(deadline)? {
            match byte {
                ACK => return Ok(()),
                NAK => continue 'tries,
                _ => count_cancel(byte, &mut cancels)?,
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        silences += 1;
        if silences >= MAX_SILENCES {
            break;
        }
    }
    Err(TransferError::TooManyErrors("end of file not acknowledged".into()))
}

/// Two cancel characters in a row end the transfer. A single one can be noise.
fn count_cancel(byte: u8, cancels: &mut u32) -> Result<(), TransferError> {
    *cancels = if byte == CAN { *cancels + 1 } else { 0 };
    if *cancels >= 2 { Err(TransferError::RemoteCancelled) } else { Ok(()) }
}

// MARK: Receiving

pub(super) fn receive_xmodem(
    name: String,
    options: &TransferOptions,
    budget: ReceiveBudget,
    channel: &TransferChannel,
    reporter: &mut Reporter,
    keep: &mut Keep,
) -> Result<(), TransferError> {
    reporter.begin_file(0, &name, None, "Waiting for sender…");
    let check = if options.xmodem_crc { Check::Crc } else { Check::Sum };
    let mut data = receive_data(check, None, &budget, channel, reporter)?;
    if options.xmodem_trim_padding {
        let end = data.iter().rposition(|&byte| byte != SUB).map_or(0, |last| last + 1);
        data.truncate(end);
    }
    keep_file(TransferFile { name, data, modified: None }, reporter, keep)?;
    match channel.write(&[ACK]) {
        // The file is whole and saved.
        Err(TransferError::LinkLost(_)) => Ok(()),
        result => result,
    }
}

pub(super) fn receive_ymodem(
    mut budget: ReceiveBudget,
    channel: &TransferChannel,
    reporter: &mut Reporter,
    keep: &mut Keep,
) -> Result<(), TransferError> {
    for index in 0.. {
        reporter.progress.bytes = 0;
        reporter.progress.total = None;
        reporter.status(if index == 0 { "Waiting for sender…" } else { "Waiting for next file…" });
        let Some(info) = receive_header(channel)? else { return Ok(()) };
        // A sender that does not know the size may declare 0. If the file is empty, no data comes.
        let size = info.size.filter(|&size| size > 0);
        budget.check_declared(size)?;
        channel.write(&[ACK])?;
        reporter.begin_file(index, &info.name, size, "Receiving");
        let mut data = receive_data(Check::Crc, size, &budget, channel, reporter)?;
        if let Some(size) = size {
            if (data.len() as u64) < size {
                let error = format!("the sender ended {} before it was complete", info.name);
                return Err(TransferError::Protocol(error));
            }
            // The rest is padding.
            data.truncate(size as usize);
        }
        let file = TransferFile { name: info.name, data, modified: info.modified };
        budget.add(&file);
        keep_file(file, reporter, keep)?;
        // Saving can take longer than the sender waits, and it then repeats its EOT. One answer is for all of them:
        // a second would be taken for the answer to the next header.
        skip_old_input(channel)?;
        channel.write(&[ACK])?;
    }
    Ok(())
}

fn keep_file(file: TransferFile, reporter: &mut Reporter, keep: &mut Keep) -> Result<(), TransferError> {
    let size = file.size();
    keep(file)?;
    reporter.completed += size;
    Ok(())
}

/// Asks for a YMODEM header until one arrives. None is the empty header that ends the batch, already confirmed;
/// any other is left for the caller to confirm or refuse.
fn receive_header(channel: &TransferChannel) -> Result<Option<FileInfo>, TransferError> {
    let mut request = START_CRC;
    for _ in 0..START_TRIES {
        channel.write(&[request])?;
        request = START_CRC;
        match read_block(channel, Check::Crc, START_INTERVAL)? {
            Incoming::Block { number: 0, data } if data[0] == 0 => {
                channel.write(&[ACK])?;
                return Ok(None);
            }
            Incoming::Block { number: 0, data } => return Ok(Some(FileInfo::parse(&data))),
            Incoming::Block { .. } => {
                return Err(TransferError::Protocol("the sender gives no file name; it may be using XMODEM".into()));
            }
            // The sender missed the answer to its EOT and waits for it.
            Incoming::End => channel.write(&[ACK])?,
            Incoming::Damaged => request = NAK,
            Incoming::Silence => {}
        }
    }
    Err(TransferError::Timeout("waiting for the YMODEM header".into()))
}

/// Receives the blocks of one file, the padding included. The final EOT is left for the caller to confirm, once
/// the file is safe.
fn receive_data(
    check: Check,
    size: Option<u64>,
    budget: &ReceiveBudget,
    channel: &TransferChannel,
    reporter: &mut Reporter,
) -> Result<Vec<u8>, TransferError> {
    let mut data = Vec::new();
    let mut next: u8 = 1;
    let mut started = false;
    let mut end_seen = false;
    let mut requests = 1;
    let mut faults = 0;
    channel.write(&[check.request()])?;
    loop {
        match read_block(channel, check, if started { BLOCK_WAIT } else { START_INTERVAL })? {
            Incoming::Block { number, data: block } if number == next => {
                data.extend(block);
                budget.check_received(data.len(), size, MAX_PADDING)?;
                started = true;
                next = next.wrapping_add(1);
                faults = 0;
                end_seen = false;
                let done = data.len() as u64;
                reporter.progress.bytes = size.map_or(done, |size| size.min(done));
                reporter.report();
                channel.write(&[ACK])?;
                continue;
            }
            // Sent again because the answer was lost.
            Incoming::Block { number, .. } if number == next.wrapping_sub(1) => {
                channel.write(&[ACK])?;
                if !started {
                    channel.write(&[check.request()])?;
                }
            }
            Incoming::Block { number, .. } => {
                return Err(TransferError::Protocol(format!("block {number} out of sequence (expected {next})")));
            }
            Incoming::End if end_seen => return Ok(data),
            // The first is always refused, and a sender that means it repeats it. It can also be the last byte of a
            // block whose start was lost: silence follows that one too.
            Incoming::End => {
                end_seen = true;
                channel.write(&[NAK])?;
                continue;
            }
            Incoming::Silence if !started => {
                if requests > START_TRIES {
                    return Err(TransferError::Timeout("waiting for the sender".into()));
                }
                requests += 1;
                // After an EOT the sender expects an answer, not a request.
                channel.write(&[if end_seen { NAK } else { check.request() }])?;
                continue;
            }
            Incoming::Damaged | Incoming::Silence => {
                reporter.error();
                channel.write(&[NAK])?;
            }
        }
        faults += 1;
        if faults >= MAX_TRIES {
            return Err(TransferError::TooManyErrors(format!("receiving block {next}")));
        }
    }
}

enum Incoming {
    Block { number: u8, data: Vec<u8> },
    End,
    Damaged,
    Silence,
}

/// Reads a block or an EOT, skipping what comes before it. `wait` limits the whole wait for its first byte, so
/// that a device that keeps printing cannot put off the next request.
fn read_block(channel: &TransferChannel, check: Check, wait: Duration) -> Result<Incoming, TransferError> {
    let deadline = channel.deadline(wait);
    let mut cancels = 0;
    let mut skipped = false;
    while let Some(first) = channel.read_byte_by(deadline)? {
        let size = match first {
            SOH => BLOCK,
            STX => BLOCK_1K,
            EOT => {
                if channel.read_byte(END_QUIET)?.is_some() {
                    channel.purge(QUIET, BLOCK_1K * 2)?;
                }
                return Ok(Incoming::End);
            }
            _ => {
                if count_cancel(first, &mut cancels).is_err() {
                    if !skipped || is_cancel_after_noise(channel)? {
                        return Err(TransferError::RemoteCancelled);
                    }
                    channel.purge(QUIET, BLOCK_1K * 2)?;
                    return Ok(Incoming::Damaged);
                }
                skipped |= first != CAN;
                if Instant::now() >= deadline {
                    break;
                }
                continue;
            }
        };
        let sum_size = check.of(&[]).len();
        let mut packet = channel.read_up_to(2, BYTE_WAIT)?;
        if packet.len() == 2 && packet[0] == !packet[1] {
            packet.extend(channel.read_up_to(size + sum_size, BYTE_WAIT)?);
            if packet.len() == 2 + size + sum_size && check.of(&packet[2..2 + size]) == packet[2 + size..] {
                let number = packet[0];
                packet.truncate(2 + size);
                packet.drain(..2);
                return Ok(Incoming::Block { number, data: packet });
            }
        }
        if ends_with_cancel(&packet) {
            return Err(TransferError::RemoteCancelled);
        }
        channel.purge(QUIET, BLOCK_1K * 2)?;
        return Ok(Incoming::Damaged);
    }
    Ok(Incoming::Silence)
}

/// Whether two cancel characters that came after other bytes are meant as such. Then silence follows, or more of
/// them and backspaces. Data follows when they belong to a block whose start was lost.
fn is_cancel_after_noise(channel: &TransferChannel) -> Result<bool, TransferError> {
    for _ in 2..CANCEL_LENGTH {
        match channel.read_byte(QUIET)? {
            Some(CAN | BS) => {}
            Some(_) => return Ok(false),
            None => break,
        }
    }
    Ok(true)
}

/// Whether a block was broken off by a sender that cancelled in the middle of it.
fn ends_with_cancel(bytes: &[u8]) -> bool {
    let end = bytes.iter().rposition(|&byte| byte != BS).map_or(0, |last| last + 1);
    bytes[..end].ends_with(&[CAN; CANCEL_LENGTH])
}

// MARK: File information

/// What YMODEM and ZMODEM say about a file: its name, a NUL, then size, time (octal), mode, serial number, files
/// left and bytes left. Senders leave out what they do not know.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct FileInfo {
    pub name: String,
    pub size: Option<u64>,
    pub modified: Option<SystemTime>,
}

impl FileInfo {
    /// Longest name sent, so that the information fits a 1K block.
    const MAX_NAME: usize = 900;

    /// The year 10000. Later times are not times.
    const MAX_TIME: u64 = 253_402_300_800;

    pub fn encode(file: &TransferFile, files_left: usize, bytes_left: u64) -> Vec<u8> {
        let modified = file.modified.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok());
        let seconds = modified.map_or(0, |time| time.as_secs());
        let mut out = Self::encode_name(file);
        out.extend(format!("{} {seconds:o} 100644 0 {files_left} {bytes_left}\0", file.size()).bytes());
        out
    }

    fn encode_simplified(file: &TransferFile) -> Vec<u8> {
        let mut out = Self::encode_name(file);
        out.extend(format!("{}\0", file.size()).bytes());
        out
    }

    fn encode_name(file: &TransferFile) -> Vec<u8> {
        let name = file.name.replace('\0', "");
        // An empty name would end the batch.
        let name = if name.is_empty() { "unnamed" } else { &name[..name.floor_char_boundary(Self::MAX_NAME)] };
        let mut out = name.as_bytes().to_vec();
        out.push(0);
        out
    }

    /// Reads what a sender declares. The name is made safe to show and to save under; a number that makes no
    /// sense is taken as not given.
    pub fn parse(bytes: &[u8]) -> Self {
        let mut parts = bytes.split(|&byte| byte == 0);
        let name = String::from_utf8_lossy(parts.next().unwrap_or_default());
        let fields = String::from_utf8_lossy(parts.next().unwrap_or_default());
        let mut fields = fields.split_whitespace();
        let size = fields.next().and_then(|size| size.parse().ok());
        let seconds = fields.next().and_then(|time| u64::from_str_radix(time, 8).ok());
        let modified = seconds
            .filter(|seconds| (1..Self::MAX_TIME).contains(seconds))
            .and_then(|seconds| SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(seconds)));
        Self { name: super::safe_file_name(&name), size, modified }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, size: usize) -> TransferFile {
        TransferFile { name: name.into(), data: vec![0; size], modified: None }
    }

    #[test]
    fn a_simplified_header_has_only_name_and_size() {
        assert_eq!(FileInfo::encode_simplified(&file("x.bin", 10)), b"x.bin\x0010\0");
    }

    #[test]
    fn headers_survive_a_round_trip() {
        let modified = Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        let sent = TransferFile { modified, ..file("größe 1.bin", 10) };
        let info = FileInfo::parse(&FileInfo::encode(&sent, 3, 99));
        assert_eq!(info, FileInfo { name: sent.name, size: Some(10), modified });
    }

    #[test]
    fn a_long_name_still_fits_a_block() {
        let header = FileInfo::encode(&file(&"é".repeat(2000), 1), usize::MAX, u64::MAX);
        assert!(header.len() <= BLOCK_1K, "{}", header.len());
    }

    #[test]
    fn senseless_numbers_count_as_not_given() {
        for (text, size) in [
            ("-12 0 0", None),
            ("0", Some(0)),
            ("big", None),
            ("", None),
            ("18446744073709551615", Some(u64::MAX)),
            ("18446744073709551616", None),
        ] {
            let info = FileInfo::parse(format!("fw.bin\0{text}\0\0").as_bytes());
            assert_eq!((info.name.as_str(), info.size), ("fw.bin", size), "{text}");
        }
        assert_eq!(FileInfo::parse(b"a\x001 1777777777777777777777").modified, None);
        assert_eq!(FileInfo::parse(b"a\x001 0").modified, None);
        // No NUL at all.
        assert_eq!(FileInfo::parse(&[b'a'; 128]).size, None);
    }

    #[test]
    fn an_interrupted_block_that_ends_in_cancels_is_a_cancel() {
        assert!(ends_with_cancel(b"data\x18\x18\x18\x18\x18\x08\x08"));
        assert!(!ends_with_cancel(b"data\x18\x18 more"));
        assert!(!ends_with_cancel(b"\x08\x08"));
    }
}
