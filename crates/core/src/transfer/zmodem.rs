//! ZMODEM: streaming with CRC-32, resumed from the last good position after an error.
//!
//! Every answer of a receiver is a short header, and two answers of the same kind look the same. What keeps a late
//! one from being taken for the next is the order of things: a receiver asks for a position only after a file's
//! header, and announces itself ready only when it has no file open. So a sender that has seen the position asked
//! for knows that the next "ready" means the file is complete, and one that has not seen it ignores "ready".

use std::time::{Duration, Instant};

use super::crc::{CRC32_START, crc16, crc16_update, crc32, crc32_update};
use super::xymodem::FileInfo;
use super::{Keep, ReceiveBudget, Reporter, TransferChannel, TransferError, TransferFile};

const ZPAD: u8 = b'*';
const ZDLE: u8 = 0x18;
const XON: u8 = 0x11;

/// The header formats.
const ZBIN: u8 = b'A';
const ZHEX: u8 = b'B';
const ZBIN32: u8 = b'C';

/// What ends a piece of data: the frame ends here, goes on, goes on and wants an answer, ends and wants an answer.
const ZCRCE: u8 = b'h';
const ZCRCG: u8 = b'i';
const ZCRCQ: u8 = b'j';
const ZCRCW: u8 = b'k';
/// Escapes for 0x7F and 0xFF.
const ZRUB0: u8 = b'l';
const ZRUB1: u8 = b'm';

const ZRQINIT: u8 = 0;
const ZRINIT: u8 = 1;
const ZSINIT: u8 = 2;
const ZACK: u8 = 3;
const ZFILE: u8 = 4;
const ZSKIP: u8 = 5;
const ZNAK: u8 = 6;
const ZABORT: u8 = 7;
const ZFIN: u8 = 8;
const ZRPOS: u8 = 9;
const ZDATA: u8 = 10;
const ZEOF: u8 = 11;
const ZFERR: u8 = 12;
const ZCRC: u8 = 13;
const ZCHALLENGE: u8 = 14;
const ZCAN: u8 = 16;

/// What a receiver can do, in the last byte of its ZRINIT: send and receive at once, receive while it writes to
/// disk, check CRC-32; and whether it wants every control character escaped.
const CANFDX: u8 = 0x01;
const CANOVIO: u8 = 0x02;
const CANFC32: u8 = 0x20;
const ESCCTL: u8 = 0x40;

/// In the last byte of ZFILE: do not convert line endings.
const ZCBIN: u8 = 1;

const PIECE: usize = 1024;
const MAX_PIECE: usize = 8192;

/// How much longer than declared a file may be, as one that is still written to grows while it is sent.
const MAX_GROWTH: u64 = 8 << 10;

const ANSWER_WAIT: Duration = Duration::from_secs(10);
const START_WAIT: Duration = Duration::from_secs(5);
const START_TRIES: u32 = 6;
const BYTE_WAIT: Duration = Duration::from_secs(10);
const HEADER_BYTE_WAIT: Duration = Duration::from_secs(1);
/// After a "ready" in answer to a file's header: time for the real answer, if the "ready" was an old one.
const STALE_WAIT: Duration = Duration::from_secs(1);
/// Silence after which there are no more answers on their way.
const QUIET: Duration = Duration::from_millis(50);

/// Failures in a row, without progress in between, that end a transfer.
const MAX_ERRORS: u32 = 10;
const MAX_IDLE: u32 = 6;
/// Headers in a row that bring a receiver no further.
const MAX_FRUITLESS: u32 = 64;

/// Recognises a ZMODEM sender by the header it starts with, in what a device sends while no transfer runs.
#[derive(Clone, Debug, Default)]
pub struct ZmodemDetector {
    /// How much of the pattern the latest bytes match.
    matched: usize,
}

impl ZmodemDetector {
    const PATTERN: [u8; 6] = [ZPAD, ZPAD, ZDLE, ZHEX, b'0', b'0'];

    /// True when a sender has announced itself in `bytes`, or partly in those before. Then start receiving.
    pub fn feed(&mut self, bytes: &[u8]) -> bool {
        for &byte in bytes {
            self.matched = match byte {
                _ if byte == Self::PATTERN[self.matched] => self.matched + 1,
                // Any number of asterisks may come before the two that count.
                ZPAD => self.matched.min(2),
                _ => 0,
            };
            if self.matched == Self::PATTERN.len() {
                self.matched = 0;
                return true;
            }
        }
        false
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    frame: u8,
    arg: [u8; 4],
}

impl Header {
    fn new(frame: u8) -> Self {
        Self { frame, arg: [0; 4] }
    }

    /// Positions fit because files over 4 GB are neither sent nor received.
    fn at(frame: u8, position: usize) -> Self {
        Self { frame, arg: (position as u32).to_le_bytes() }
    }

    fn position(&self) -> usize {
        u32::from_le_bytes(self.arg) as usize
    }

    fn body(&self) -> [u8; 5] {
        let [a, b, c, d] = self.arg;
        [self.frame, a, b, c, d]
    }

    fn hex(&self) -> Vec<u8> {
        let mut out = vec![ZPAD, ZPAD, ZDLE, ZHEX];
        let body = self.body();
        for byte in body.into_iter().chain(crc16(&body).to_be_bytes()) {
            out.extend(format!("{byte:02x}").bytes());
        }
        out.extend([b'\r', b'\n' | 0x80]);
        if self.frame != ZFIN && self.frame != ZACK {
            out.push(XON);
        }
        out
    }
}

/// Writes binary headers and data the way the receiver asked for.
#[derive(Clone, Copy, Debug, Default)]
struct Encoder {
    crc32: bool,
    escape_controls: bool,
}

impl Encoder {
    fn header(self, header: Header) -> Vec<u8> {
        let body = header.body();
        let mut out = vec![ZPAD, ZDLE, if self.crc32 { ZBIN32 } else { ZBIN }];
        self.escape(&body, &mut out);
        if self.crc32 {
            self.escape(&crc32(&body).to_le_bytes(), &mut out);
        } else {
            self.escape(&crc16(&body).to_be_bytes(), &mut out);
        }
        out
    }

    fn data(self, data: &[u8], end: u8) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len() + data.len() / 8 + 8);
        self.escape(data, &mut out);
        out.extend([ZDLE, end]);
        if self.crc32 {
            let crc = !crc32_update(crc32_update(CRC32_START, data), &[end]);
            self.escape(&crc.to_le_bytes(), &mut out);
        } else {
            self.escape(&crc16_update(crc16(data), &[end]).to_be_bytes(), &mut out);
        }
        out
    }

    /// Escapes what a line or a modem could act on. A CR counts only after "@": together they are a command to
    /// some networks.
    fn escape(self, bytes: &[u8], out: &mut Vec<u8>) {
        let mut last = 0;
        for &byte in bytes {
            let escape = match byte & 0x7F {
                0x10 | 0x11 | 0x13 => true,
                0x0D if last & 0x7F == b'@' => true,
                _ => byte == ZDLE || (self.escape_controls && byte & 0x60 == 0),
            };
            if escape {
                out.extend([ZDLE, byte ^ 0x40]);
            } else {
                out.push(byte);
            }
            last = byte;
        }
    }
}

// MARK: Reading

enum Unit {
    Byte(u8),
    /// The end of a piece of data, with the code that says how it goes on.
    End(u8),
}

/// Reads a byte and undoes its escape. None when the line fails: silence, or an escape that does not exist.
/// Flow control characters are never data. Five cancels in a row end the transfer.
fn read_unit(channel: &TransferChannel) -> Result<Option<Unit>, TransferError> {
    let mut cancels = 0;
    while let Some(byte) = channel.read_byte(BYTE_WAIT)? {
        match byte {
            0x11 | 0x13 | 0x91 | 0x93 => {}
            ZDLE => {
                cancels += 1;
                if cancels >= 5 {
                    return Err(TransferError::RemoteCancelled);
                }
            }
            _ if cancels == 0 => return Ok(Some(Unit::Byte(byte))),
            ZCRCE | ZCRCG | ZCRCQ | ZCRCW => return Ok(Some(Unit::End(byte))),
            ZRUB0 => return Ok(Some(Unit::Byte(0x7F))),
            ZRUB1 => return Ok(Some(Unit::Byte(0xFF))),
            _ if byte & 0x60 == 0x40 => return Ok(Some(Unit::Byte(byte ^ 0x40))),
            _ => break,
        }
    }
    Ok(None)
}

fn read_escaped<const N: usize>(channel: &TransferChannel) -> Result<Option<[u8; N]>, TransferError> {
    let mut out = [0; N];
    for byte in &mut out {
        match read_unit(channel)? {
            Some(Unit::Byte(value)) => *byte = value,
            _ => return Ok(None),
        }
    }
    Ok(Some(out))
}

/// Reads a piece of data and the code it ends with. None when it is damaged.
fn read_data(channel: &TransferChannel, wide: bool) -> Result<Option<(Vec<u8>, u8)>, TransferError> {
    let mut data = Vec::with_capacity(PIECE);
    let end = loop {
        match read_unit(channel)? {
            Some(Unit::Byte(_)) if data.len() >= MAX_PIECE => return Ok(None),
            Some(Unit::Byte(byte)) => data.push(byte),
            Some(Unit::End(end)) => break end,
            None => return Ok(None),
        }
    };
    let intact = if wide {
        let crc = !crc32_update(crc32_update(CRC32_START, &data), &[end]);
        read_escaped(channel)? == Some(crc.to_le_bytes())
    } else {
        read_escaped(channel)? == Some(crc16_update(crc16(&data), &[end]).to_be_bytes())
    };
    Ok(intact.then_some((data, end)))
}

/// Finds the next intact header, skipping everything else. None when `deadline` passes without one. The flag
/// says whether the data that follows carries CRC-32.
fn read_header(channel: &TransferChannel, deadline: Instant) -> Result<Option<(Header, bool)>, TransferError> {
    let mut cancels = 0;
    while let Some(byte) = channel.read_byte_by(deadline)? {
        cancels = if byte == ZDLE { cancels + 1 } else { 0 };
        if cancels >= 5 {
            return Err(TransferError::RemoteCancelled);
        }
        if byte == ZPAD
            && let Some(found) = read_header_after_pad(channel)?
        {
            return Ok(Some(found));
        }
        if Instant::now() >= deadline {
            break;
        }
    }
    Ok(None)
}

fn read_header_after_pad(channel: &TransferChannel) -> Result<Option<(Header, bool)>, TransferError> {
    let mut next = channel.read_byte(HEADER_BYTE_WAIT)?;
    while next == Some(ZPAD) {
        next = channel.read_byte(HEADER_BYTE_WAIT)?;
    }
    if next != Some(ZDLE) {
        return Ok(None);
    }
    let header = |body: &[u8; 5]| {
        let [frame, a, b, c, d] = *body;
        Header { frame, arg: [a, b, c, d] }
    };
    match channel.read_byte(HEADER_BYTE_WAIT)? {
        Some(ZHEX) => {
            let mut raw = [0; 7];
            for byte in &mut raw {
                let (Some(high), Some(low)) = (read_hex_digit(channel)?, read_hex_digit(channel)?) else {
                    return Ok(None);
                };
                *byte = high << 4 | low;
            }
            let [body @ .., high, low] = &raw;
            if crc16(body) != u16::from_be_bytes([*high, *low]) {
                return Ok(None);
            }
            // The CR LF belongs to the header; an XON after it is skipped by whoever reads next.
            if channel.read_byte(HEADER_BYTE_WAIT / 2)?.is_some_and(|byte| byte & 0x7F == b'\r') {
                channel.read_byte(HEADER_BYTE_WAIT / 2)?;
            }
            Ok(Some((header(body), false)))
        }
        Some(ZBIN) => Ok(read_escaped::<7>(channel)?.and_then(|raw| {
            let [body @ .., high, low] = &raw;
            (crc16(body) == u16::from_be_bytes([*high, *low])).then(|| (header(body), false))
        })),
        Some(ZBIN32) => Ok(read_escaped::<9>(channel)?.and_then(|raw| {
            let [body @ .., a, b, c, d] = &raw;
            (crc32(body) == u32::from_le_bytes([*a, *b, *c, *d])).then(|| (header(body), true))
        })),
        _ => Ok(None),
    }
}

fn read_hex_digit(channel: &TransferChannel) -> Result<Option<u8>, TransferError> {
    let digit = channel.read_byte(HEADER_BYTE_WAIT)?;
    Ok(digit.and_then(|digit| char::from(digit).to_digit(16)).map(|digit| digit as u8))
}

// MARK: Sending

pub(super) fn send(
    files: &[TransferFile],
    channel: &TransferChannel,
    reporter: &mut Reporter,
) -> Result<(), TransferError> {
    reporter.status("Waiting for receiver…");
    // Typed at a shell, this starts the receiver. One that is already waiting skips it.
    channel.write(b"rz\r")?;
    let sender = Sender::connect(channel)?;
    let mut bytes_left = files.iter().map(TransferFile::size).sum();
    for (index, file) in files.iter().enumerate() {
        reporter.begin_file(index, &file.name, Some(file.size()), "Sending");
        let info = FileInfo::encode(file, files.len() - index, bytes_left);
        bytes_left -= file.size();
        if sender.send_file(&file.data, &info, reporter)? {
            reporter.completed += file.size();
        } else {
            reporter.skipped.push(file.name.clone());
            reporter.status("Skipped by receiver");
        }
    }
    reporter.status("Finishing");
    end_of_session(sender.finish())
}

/// Once every file is confirmed, a connection that ends early has nothing left to lose.
fn end_of_session(result: Result<(), TransferError>) -> Result<(), TransferError> {
    match result {
        Err(TransferError::LinkLost(_)) => Ok(()),
        result => result,
    }
}

struct Sender<'a> {
    channel: &'a TransferChannel,
    encoder: Encoder,
    /// How much the receiver can take before it needs a pause, if it said so.
    window: Option<usize>,
}

/// What a receiver says about the data it gets.
enum Answer {
    /// It has the file.
    Complete,
    /// It wants the data from this position on.
    From(usize),
    /// It does not want the rest of the file.
    Skip,
    Nothing,
}

impl<'a> Sender<'a> {
    /// Waits until a receiver says it is ready, and notes how it wants its data.
    fn connect(channel: &'a TransferChannel) -> Result<Self, TransferError> {
        for _ in 0..START_TRIES {
            channel.write(&Header::new(ZRQINIT).hex())?;
            let deadline = channel.deadline(START_WAIT);
            while let Some((header, _)) = read_header(channel, deadline)? {
                match header.frame {
                    ZRINIT => {
                        let [low, high, _, flags] = header.arg;
                        let window = usize::from(u16::from_le_bytes([low, high]));
                        return Ok(Self {
                            channel,
                            encoder: Encoder { crc32: flags & CANFC32 != 0, escape_controls: flags & ESCCTL != 0 },
                            window: (window > 0).then_some(window),
                        });
                    }
                    ZCHALLENGE => channel.write(&Header { frame: ZACK, ..header }.hex())?,
                    _ => check_refusal(header)?,
                }
            }
        }
        Err(TransferError::Timeout("waiting for the ZMODEM receiver".into()))
    }

    /// Sends one file. False when the receiver does not want it.
    fn send_file(&self, data: &[u8], info: &[u8], reporter: &mut Reporter) -> Result<bool, TransferError> {
        let Some(start) = self.offer(data, info)? else { return Ok(false) };
        let mut position = start.min(data.len());
        // The furthest position asked for. Asking for less again and again is not progress.
        let mut furthest = position;
        let mut errors = 0;
        loop {
            let answer = match self.stream(data, &mut position, reporter)? {
                Answer::Nothing => self.end_file(data.len())?,
                answer => answer,
            };
            match answer {
                Answer::Complete => return Ok(true),
                Answer::Skip => return Ok(false),
                Answer::Nothing => {}
                Answer::From(wanted) => {
                    position = wanted.min(data.len());
                    reporter.error();
                    if position > furthest {
                        furthest = position;
                        errors = 0;
                    }
                }
            }
            errors += 1;
            if errors >= MAX_ERRORS {
                return Err(TransferError::TooManyErrors("the receiver keeps asking for the same data".into()));
            }
        }
    }

    /// Announces a file. Returns the position the receiver wants it from, or None when it does not want it.
    fn offer(&self, data: &[u8], info: &[u8]) -> Result<Option<usize>, TransferError> {
        let mut announcement = self.encoder.header(Header { frame: ZFILE, arg: [0, 0, 0, ZCBIN] });
        announcement.extend(self.encoder.data(info, ZCRCW));
        for _ in 0..MAX_ERRORS {
            self.channel.write(&announcement)?;
            let mut deadline = self.channel.deadline(ANSWER_WAIT);
            while let Some((header, _)) = read_header(self.channel, deadline)? {
                match header.frame {
                    ZRPOS => return Ok(Some(header.position())),
                    ZSKIP => return Ok(None),
                    ZNAK => break,
                    // Either an old one, or the receiver has not seen the announcement.
                    ZRINIT => deadline = deadline.min(self.channel.deadline(STALE_WAIT)),
                    // It has a file of this name and compares the part it has. 0 means all of it.
                    ZCRC => {
                        let length = match header.position() {
                            0 => data.len(),
                            length => length.min(data.len()),
                        };
                        let arg = crc32(&data[..length]).to_le_bytes();
                        self.channel.write(&Header { frame: ZCRC, arg }.hex())?;
                    }
                    _ => check_refusal(header)?,
                }
            }
        }
        Err(TransferError::TooManyErrors("file header not accepted".into()))
    }

    /// Sends data from `position` to the end, unless the receiver asks for something else meanwhile.
    fn stream(&self, data: &[u8], position: &mut usize, reporter: &mut Reporter) -> Result<Answer, TransferError> {
        let mut unanswered = 0;
        while *position < data.len() {
            self.channel.write(&self.encoder.header(Header::at(ZDATA, *position)))?;
            let frame_end = match self.window {
                Some(window) => data.len().min(*position + window),
                None => data.len(),
            };
            while *position < frame_end {
                let end = frame_end.min(*position + PIECE);
                let code = match end {
                    _ if end == data.len() => ZCRCE,
                    _ if end == frame_end => ZCRCW,
                    _ => ZCRCG,
                };
                self.channel.write(&self.encoder.data(&data[*position..end], code))?;
                *position = end;
                reporter.at(end);
                if self.channel.has_input() {
                    match self.interruption()? {
                        Answer::Nothing => {}
                        answer => return Ok(answer),
                    }
                }
            }
            if *position < data.len() {
                match self.wait_for_room()? {
                    Some(Answer::Nothing) => unanswered = 0,
                    Some(answer) => return Ok(answer),
                    // If only the answer was lost, the next data shows it.
                    None => unanswered += 1,
                }
                if unanswered >= 3 {
                    return Err(TransferError::Timeout("waiting for the receiver to take more data".into()));
                }
            }
        }
        Ok(Answer::Nothing)
    }

    /// Reads what the receiver has sent while data was streaming. Of several requests the last one counts.
    fn interruption(&self) -> Result<Answer, TransferError> {
        let mut answer = Answer::Nothing;
        for _ in 0..MAX_FRUITLESS {
            let Some((header, _)) = read_header(self.channel, self.channel.deadline(QUIET))? else { break };
            match header.frame {
                ZRPOS => answer = Answer::From(header.position()),
                ZSKIP => return Ok(Answer::Skip),
                _ => check_refusal(header)?,
            }
        }
        Ok(answer)
    }

    /// Waits for a receiver with a small buffer to empty it. None when it does not answer.
    fn wait_for_room(&self) -> Result<Option<Answer>, TransferError> {
        let deadline = self.channel.deadline(ANSWER_WAIT);
        while let Some((header, _)) = read_header(self.channel, deadline)? {
            match header.frame {
                ZACK => return Ok(Some(Answer::Nothing)),
                ZRPOS => return Ok(Some(Answer::From(header.position()))),
                ZSKIP => return Ok(Some(Answer::Skip)),
                _ => check_refusal(header)?,
            }
        }
        Ok(None)
    }

    fn end_file(&self, size: usize) -> Result<Answer, TransferError> {
        for _ in 0..MAX_ERRORS {
            self.channel.write(&self.encoder.header(Header::at(ZEOF, size)))?;
            let deadline = self.channel.deadline(ANSWER_WAIT);
            while let Some((header, _)) = read_header(self.channel, deadline)? {
                match header.frame {
                    ZRINIT => return Ok(Answer::Complete),
                    ZRPOS => return Ok(Answer::From(header.position())),
                    ZSKIP => return Ok(Answer::Skip),
                    ZNAK => break,
                    _ => check_refusal(header)?,
                }
            }
        }
        Err(TransferError::Timeout("waiting for the receiver to confirm the file".into()))
    }

    /// Ends the session. The receiver has confirmed every file, so it does not matter if it no longer answers.
    fn finish(&self) -> Result<(), TransferError> {
        'tries: for _ in 0..3 {
            self.channel.write(&Header::new(ZFIN).hex())?;
            let deadline = self.channel.deadline(START_WAIT);
            while let Some((header, _)) = read_header(self.channel, deadline)? {
                if header.frame == ZFIN {
                    break 'tries;
                }
            }
        }
        // Over and out.
        self.channel.write(b"OO")
    }
}

/// Ends the transfer when the receiver gives up.
fn check_refusal(header: Header) -> Result<(), TransferError> {
    match header.frame {
        ZCAN | ZABORT => Err(TransferError::RemoteCancelled),
        ZFERR => Err(TransferError::Remote("the receiver could not write the file".into())),
        _ => Ok(()),
    }
}

// MARK: Receiving

pub(super) fn receive(
    budget: ReceiveBudget,
    channel: &TransferChannel,
    reporter: &mut Reporter,
    keep: &mut Keep,
) -> Result<(), TransferError> {
    Receiver { channel, budget, reporter, keep, file: None, files_done: 0, errors: 0, fruitless: 0 }.run()
}

struct Receiver<'a, 'r> {
    channel: &'a TransferChannel,
    budget: ReceiveBudget,
    reporter: &'a mut Reporter<'r>,
    keep: &'a mut Keep<'a>,
    /// The file being received and its data so far.
    file: Option<(FileInfo, Vec<u8>)>,
    files_done: usize,
    errors: u32,
    fruitless: u32,
}

impl Receiver<'_, '_> {
    fn run(mut self) -> Result<(), TransferError> {
        self.reporter.status("Waiting for sender…");
        self.request()?;
        let mut idle = 0;
        loop {
            let Some((header, wide)) = read_header(self.channel, self.channel.deadline(ANSWER_WAIT))? else {
                idle += 1;
                if idle > MAX_IDLE {
                    return Err(TransferError::Timeout("waiting for the ZMODEM sender".into()));
                }
                self.request()?;
                continue;
            };
            idle = 0;
            self.fruitless += 1;
            if self.fruitless > MAX_FRUITLESS {
                return Err(TransferError::TooManyErrors("the sender repeats itself".into()));
            }
            match header.frame {
                ZRQINIT => self.request()?,
                // The string a sender wants to be interrupted with. Nothing here interrupts.
                ZSINIT => {
                    let answer = if read_data(self.channel, wide)?.is_some() { ZACK } else { ZNAK };
                    self.answer(Header::new(answer))?;
                }
                ZFILE => self.begin_file(wide)?,
                ZDATA => self.receive_data(header.position(), wide)?,
                ZEOF => self.end_file(header.position())?,
                ZFIN => {
                    if let Some((open, _)) = &self.file {
                        let error = format!("the sender ended before {} was complete", open.name);
                        return Err(TransferError::Protocol(error));
                    }
                    return end_of_session(self.finish());
                }
                ZCAN | ZABORT => return Err(TransferError::RemoteCancelled),
                _ => {}
            }
        }
    }

    fn answer(&self, header: Header) -> Result<(), TransferError> {
        self.channel.write(&header.hex())
    }

    /// Says what is wanted next: the rest of the open file, or a new one.
    fn request(&self) -> Result<(), TransferError> {
        self.answer(match &self.file {
            Some((_, data)) => Header::at(ZRPOS, data.len()),
            None => Header { frame: ZRINIT, arg: [0, 0, 0, CANFDX | CANOVIO | CANFC32] },
        })
    }

    fn begin_file(&mut self, wide: bool) -> Result<(), TransferError> {
        let Some((info, _)) = read_data(self.channel, wide)? else {
            return self.answer(Header::new(ZNAK));
        };
        if info.first().is_none_or(|&first| first == 0) {
            return self.answer(Header::new(ZSKIP));
        }
        let info = FileInfo::parse(&info);
        // A sender repeats the header when it missed the answer, but not once it has sent data.
        if let Some((open, _)) = self.file.as_ref().filter(|(_, data)| !data.is_empty()) {
            return Err(TransferError::Protocol(format!(
                "the sender started {} before {} was complete",
                info.name, open.name
            )));
        }
        self.budget.check_declared(info.size)?;
        self.reporter.begin_file(self.files_done, &info.name, info.size, "Receiving");
        self.file = Some((info, Vec::new()));
        self.errors = 0;
        self.request()
    }

    fn receive_data(&mut self, position: usize, wide: bool) -> Result<(), TransferError> {
        // Without an open file this is a repeat of one that is complete. The ZEOF that follows gets the answer.
        let Some((info, data)) = &mut self.file else { return Ok(()) };
        if position != data.len() {
            return self.request();
        }
        loop {
            let Some((piece, end)) = read_data(self.channel, wide)? else {
                self.reporter.error();
                self.errors += 1;
                if self.errors >= MAX_ERRORS {
                    return Err(TransferError::TooManyErrors("damaged data".into()));
                }
                // What is still on its way is skipped in the search for the next header.
                return self.request();
            };
            if piece.is_empty() {
                // Allowed, but not for ever.
                self.fruitless += 1;
                if self.fruitless > MAX_FRUITLESS {
                    return Err(TransferError::TooManyErrors("the sender sends no data".into()));
                }
            } else {
                self.errors = 0;
                self.fruitless = 0;
            }
            data.extend(piece);
            self.budget.check_received(data.len(), info.size, MAX_GROWTH)?;
            self.reporter.at(data.len());
            if matches!(end, ZCRCQ | ZCRCW) {
                self.channel.write(&Header::at(ZACK, data.len()).hex())?;
            }
            if matches!(end, ZCRCE | ZCRCW) {
                return Ok(());
            }
        }
    }

    fn end_file(&mut self, position: usize) -> Result<(), TransferError> {
        if let Some((info, data)) = self.file.take_if(|(_, data)| data.len() == position) {
            let file = TransferFile { name: info.name, data, modified: info.modified };
            let size = file.size();
            self.budget.add(&file);
            (self.keep)(file)?;
            self.reporter.completed += size;
            self.files_done += 1;
            self.fruitless = 0;
        }
        // Either ready for the next file, or data is missing from this one.
        self.request()
    }

    /// Confirms the end of the session, and takes the sender's "OO" off the line.
    fn finish(&self) -> Result<(), TransferError> {
        for _ in 0..3 {
            self.answer(Header::new(ZFIN))?;
            let deadline = self.channel.deadline(HEADER_BYTE_WAIT);
            loop {
                match self.channel.read_byte_by(deadline)? {
                    Some(b'O') => {
                        self.channel.read_byte(HEADER_BYTE_WAIT / 4)?;
                        return Ok(());
                    }
                    // The answer was lost and the sender repeats its header.
                    Some(ZPAD) => {
                        self.channel.purge(QUIET, PIECE)?;
                        break;
                    }
                    Some(_) if Instant::now() < deadline => {}
                    _ => return Ok(()),
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, OnceLock};

    use super::*;
    use crate::transfer::{TransferJob, TransferOptions, TransferProtocol, run};

    fn fed(bytes: &[u8]) -> TransferChannel {
        let channel = TransferChannel::with_time_scale(|_| Ok(()), || {}, 0.05);
        channel.feed(bytes);
        channel
    }

    fn next_header(channel: &TransferChannel) -> Option<(Header, bool)> {
        read_header(channel, channel.deadline(Duration::from_secs(5))).unwrap()
    }

    #[test]
    fn every_header_format_is_read_after_noise() {
        let header = Header::at(ZRPOS, 0x0102_0304);
        assert_eq!(header.arg, [4, 3, 2, 1]);
        for (bytes, wide) in [
            (header.hex(), false),
            (Encoder::default().header(header), false),
            (Encoder { crc32: true, ..Encoder::default() }.header(header), true),
        ] {
            let channel = fed(&[b"noise * **\x18 *\x18Bzz", &bytes[..]].concat());
            assert_eq!(next_header(&channel), Some((header, wide)));
        }
    }

    #[test]
    fn a_damaged_header_is_skipped() {
        let mut damaged = Header::at(ZDATA, 5).hex();
        damaged[8] = b'7';
        let channel = fed(&[damaged, Header::new(ZEOF).hex()].concat());
        assert_eq!(next_header(&channel), Some((Header::new(ZEOF), false)));
        assert_eq!(next_header(&channel), None);
    }

    #[test]
    fn data_survives_escaping() {
        let data: Vec<u8> = (0..=255).chain([0x40, 0x0D, 0xC0, 0x8D, 0x18, 0x18, 0x7F, 0xFF]).collect();
        for crc32 in [false, true] {
            for escape_controls in [false, true] {
                let encoded = Encoder { crc32, escape_controls }.data(&data, ZCRCW);
                assert!(!encoded.iter().any(|byte| [0x11, 0x13, 0x91, 0x93].contains(byte)));
                if escape_controls {
                    assert!(encoded.iter().all(|&byte| byte == ZDLE || byte & 0x60 != 0));
                }
                assert_eq!(read_data(&fed(&encoded), crc32).unwrap(), Some((data.clone(), ZCRCW)));
            }
        }
    }

    #[test]
    fn a_carriage_return_is_escaped_only_after_an_at_sign() {
        let mut out = Vec::new();
        Encoder::default().escape(&[0x0D, 0x40, 0x0D, 0xC0, 0x8D, 0x8D], &mut out);
        assert_eq!(out, [0x0D, 0x40, ZDLE, 0x4D, 0xC0, ZDLE, 0xCD, 0x8D]);
    }

    #[test]
    fn a_cancel_inside_data_or_a_header_is_not_a_line_error() {
        let cancel = [ZDLE; 8];
        assert_eq!(read_data(&fed(&[b"AB", &cancel[..]].concat()), true), Err(TransferError::RemoteCancelled));
        let channel = fed(&[&[ZPAD, ZDLE, ZBIN32, 0], &cancel[..]].concat());
        let deadline = channel.deadline(Duration::from_secs(5));
        assert_eq!(read_header(&channel, deadline), Err(TransferError::RemoteCancelled));
        // An escape that does not exist is one.
        assert_eq!(read_data(&fed(&[b'A', ZDLE, 0]), true), Ok(None));
    }

    #[test]
    fn a_receiver_with_a_small_buffer_is_waited_for() {
        const BUFFER: usize = 2500;
        let host = Arc::new(OnceLock::<TransferChannel>::new());
        let frames = Arc::new(Mutex::new(vec![0]));
        let (target, counted) = (host.clone(), frames.clone());
        let ready = Header { frame: ZRINIT, arg: [BUFFER as u8, (BUFFER >> 8) as u8, 0, CANFC32] };
        let write = move |bytes: &[u8]| {
            let mut frames = counted.lock().unwrap();
            let answer = match bytes {
                [ZPAD, ZPAD, ZDLE, ZHEX, b'0', b'0', ..] => Some(ready),
                [ZPAD, ZPAD, ZDLE, ZHEX, b'0', b'8', ..] => Some(Header::new(ZFIN)),
                [ZPAD, ZDLE, ZBIN32, ZFILE, ..] => Some(Header::at(ZRPOS, 0)),
                [ZPAD, ZDLE, ZBIN32, ZEOF, ..] => Some(ready),
                [b'a', ..] => {
                    let size = bytes.iter().take_while(|&&byte| byte == b'a').count();
                    *frames.last_mut().unwrap() += size;
                    let wants_answer = bytes[size + 1] == ZCRCW;
                    if wants_answer {
                        frames.push(0);
                    }
                    wants_answer.then_some(Header::new(ZACK))
                }
                _ => None,
            };
            if let Some(answer) = answer {
                target.get().unwrap().feed(&answer.hex());
            }
            Ok(())
        };
        let channel = TransferChannel::new(write, || {});
        assert!(host.set(channel.clone()).is_ok());
        let file = TransferFile { name: "f".into(), data: vec![b'a'; 6000], modified: None };
        assert_eq!(send(&[file], &channel, &mut Reporter::new(&mut |_| {})), Ok(()));
        assert_eq!(*frames.lock().unwrap(), [BUFFER, BUFFER, 1000]);
    }

    #[test]
    fn files_the_receiver_refuses_are_named() {
        for (names, refused, status) in [
            (&["old.bin", "new.bin"][..], &["old.bin"][..], "Done, some files skipped"),
            (&["old.bin"], &["old.bin"], "Skipped by receiver"),
            (&["new.bin"], &[], "Done"),
        ] {
            let host = Arc::new(OnceLock::<TransferChannel>::new());
            let target = host.clone();
            let write = move |bytes: &[u8]| {
                let answer = match bytes {
                    [ZPAD, ZPAD, ZDLE, ZHEX, b'0', b'0', ..] | [ZPAD, ZDLE, ZBIN, ZEOF, ..] => ZRINIT,
                    [ZPAD, ZPAD, ZDLE, ZHEX, b'0', b'8', ..] => ZFIN,
                    [ZPAD, ZDLE, ZBIN, ZFILE, rest @ ..] if rest.windows(3).any(|part| part == b"old") => ZSKIP,
                    [ZPAD, ZDLE, ZBIN, ZFILE, ..] => ZRPOS,
                    _ => return Ok(()),
                };
                target.get().unwrap().feed(&Header::new(answer).hex());
                Ok(())
            };
            let channel = TransferChannel::new(write, || {});
            assert!(host.set(channel.clone()).is_ok());
            let file = |name: &&str| TransferFile { name: (*name).into(), data: vec![7; 100], modified: None };
            let job = TransferJob::Send(names.iter().map(file).collect());
            let mut last = "";
            let options = TransferOptions::default();
            let outcome = run(TransferProtocol::Zmodem, job, &options, &channel, &mut |p| last = p.status);
            assert_eq!((outcome.result, last), (Ok(()), status));
            assert_eq!(outcome.skipped, refused);
            assert_eq!(outcome.bytes, 100 * (names.len() - refused.len()) as u64);
        }
    }

    #[test]
    fn a_sender_is_detected_across_split_reads() {
        let start = [&b"rz waiting ***"[..], &Header::new(ZRQINIT).hex()].concat();
        assert!(ZmodemDetector::default().feed(&start));
        let mut detector = ZmodemDetector::default();
        let found = start.iter().filter(|&&byte| detector.feed(&[byte])).count();
        assert_eq!(found, 1);
        // A receiver announcing itself, and a sender interrupted half way.
        assert!(!ZmodemDetector::default().feed(&Header::new(ZRINIT).hex()));
        let mut detector = ZmodemDetector::default();
        assert!(!detector.feed(b"**\x18B0x"));
        assert!(!detector.feed(b"0"));
    }
}
