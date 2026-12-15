//! File transfers: text, raw bytes, XMODEM, YMODEM and ZMODEM.
//!
//! A transfer runs on a thread of its own, in [`run`]. A [`TransferChannel`] joins it to the connection: the
//! session feeds it what arrives and gives it a way to write.

mod channel;
mod crc;
mod save;
mod text;
mod xymodem;
mod zmodem;

#[cfg(test)]
mod tests;

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::SystemTime;

use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};

pub use channel::TransferChannel;
pub use save::{safe_file_name, save_file};
pub use text::TextSendOptions;
pub use zmodem::ZmodemDetector;

use crate::settings::Choice;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferProtocol {
    Text,
    Raw,
    Xmodem,
    Ymodem,
    Zmodem,
}

impl Choice for TransferProtocol {
    const ALL: &'static [Self] = &[Self::Text, Self::Raw, Self::Xmodem, Self::Ymodem, Self::Zmodem];

    fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Raw => "Binary (raw)",
            Self::Xmodem => "XMODEM",
            Self::Ymodem => "YMODEM",
            Self::Zmodem => "ZMODEM",
        }
    }
}

impl TransferProtocol {
    /// What it does and when to use it, in a sentence or two.
    pub fn description(self) -> &'static str {
        match self {
            Self::Text => {
                "Sends lines with line-ending and encoding conversion. \
                 Use “Wait for echo” to paste configuration into a CLI."
            }
            Self::Raw => "Sends the file's bytes unchanged at line rate.",
            Self::Xmodem => {
                "Classic 128-byte / 1K blocks. The receiver must be started first; no file name or size is sent."
            }
            Self::Ymodem => "Batch XMODEM-1K with file names and sizes. Common for bootloaders (U-Boot loady).",
            Self::Zmodem => "Streaming with error recovery; fastest. Works with rz/sz and U-Boot loadz.",
        }
    }

    pub fn can_receive(self) -> bool {
        self.uses_input()
    }

    /// Whether one transfer can carry several files. XMODEM sends only the first file it is given.
    pub fn allows_multiple_files(self) -> bool {
        self != Self::Xmodem
    }

    /// Whether what the device sends during a transfer belongs to the protocol. If so it must not reach the
    /// terminal, and nothing else may be sent meanwhile.
    pub fn uses_input(self) -> bool {
        !matches!(self, Self::Text | Self::Raw)
    }

    /// Whether the character and line delays of the line settings apply to what is sent.
    pub fn is_paced(self) -> bool {
        self == Self::Text
    }

    /// What tells the other side to stop: cancel characters, and backspaces to erase them from a command line.
    fn cancel_sequence(self) -> &'static [u8] {
        if self.uses_input() { b"\x18\x18\x18\x18\x18\x18\x18\x18\x08\x08\x08\x08\x08\x08\x08\x08" } else { b"" }
    }
}

/// Reads the names used on a command line: `text`, `raw`, `xmodem`, `ymodem`, `zmodem`, in any case.
impl FromStr for TransferProtocol {
    type Err = String;

    fn from_str(name: &str) -> Result<Self, String> {
        match name.to_ascii_lowercase().as_str() {
            "text" => Ok(Self::Text),
            "raw" => Ok(Self::Raw),
            "xmodem" => Ok(Self::Xmodem),
            "ymodem" => Ok(Self::Ymodem),
            "zmodem" => Ok(Self::Zmodem),
            _ => Err(format!("“{name}” is not a transfer protocol: use text, raw, xmodem, ymodem or zmodem")),
        }
    }
}

/// Reads a stored choice. A value this version does not know becomes `default`, so that it costs no other choice.
fn lenient_or<'de, D, T>(deserializer: D, default: T) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or(default))
}

fn lenient<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(deserializer: D) -> Result<T, D::Error> {
    lenient_or(deserializer, T::default())
}

fn lenient_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    lenient_or(deserializer, true)
}

/// The choices of every protocol, so that they can be remembered together. Reading them never fails because of
/// a value from another version: that one becomes its default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TransferOptions {
    #[serde(deserialize_with = "lenient")]
    pub text: TextSendOptions,
    /// Send blocks of 1024 bytes (XMODEM-1K). A receiver that asks for checksums still gets 128.
    #[serde(deserialize_with = "lenient")]
    pub xmodem_1k: bool,
    /// With 1K blocks, send the end of the file in 128-byte blocks, which pads it less.
    #[serde(deserialize_with = "lenient_true")]
    pub xmodem_reduce_padding: bool,
    /// When receiving, ask for CRC-16; otherwise for the 8-bit checksum of very old senders.
    #[serde(deserialize_with = "lenient_true")]
    pub xmodem_crc: bool,
    /// Remove the 0x1A bytes at the end of a received file. XMODEM cannot say which of them are padding.
    #[serde(deserialize_with = "lenient")]
    pub xmodem_trim_padding: bool,
    #[serde(deserialize_with = "lenient_true")]
    pub ymodem_1k: bool,
    /// Send only the name and size of each file, as HyperTerminal does.
    #[serde(deserialize_with = "lenient")]
    pub ymodem_simplified_header: bool,
}

impl Default for TransferOptions {
    fn default() -> Self {
        Self {
            text: TextSendOptions::default(),
            xmodem_1k: false,
            xmodem_reduce_padding: true,
            xmodem_crc: true,
            xmodem_trim_padding: false,
            ymodem_1k: true,
            ymodem_simplified_header: false,
        }
    }
}

/// The text of each is a sentence to show to the user.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TransferError {
    #[error("Transfer cancelled.")]
    Cancelled,
    #[error("The other side cancelled the transfer.")]
    RemoteCancelled,
    /// The device went away or no longer takes data.
    #[error("The connection was lost: {0}")]
    LinkLost(String),
    #[error("Timed out {0}.")]
    Timeout(String),
    #[error("Protocol error: {0}.")]
    Protocol(String),
    #[error("Too many errors ({0}).")]
    TooManyErrors(String),
    #[error("Remote error: {0}.")]
    Remote(String),
    /// A file could not be read or saved.
    #[error("{0}")]
    File(String),
    /// An incoming file is larger than it declared or than the receive limit.
    #[error("Transfer aborted: {0}.")]
    TooLarge(String),
}

/// A file in memory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferFile {
    pub name: String,
    pub data: Vec<u8>,
    pub modified: Option<SystemTime>,
}

impl TransferFile {
    /// The largest file that can be sent. ZMODEM counts positions in 32 bits.
    pub const MAX_SEND_BYTES: u64 = u32::MAX as u64;

    /// Reads a file to send. Blocks until it is read.
    pub fn read(path: &Path) -> Result<Self, TransferError> {
        let name = path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned();
        let failed = |error: io::Error| TransferError::File(format!("Could not read {name}: {error}."));
        // Checked before opening, because opening a named pipe waits for a writer.
        let info = fs::metadata(path).map_err(failed)?;
        if !info.is_file() {
            return Err(TransferError::File(format!("{name} is not a file.")));
        }
        let mut data = Vec::new();
        fs::File::open(path).map_err(failed)?.take(Self::MAX_SEND_BYTES + 1).read_to_end(&mut data).map_err(failed)?;
        let file = Self { name, data, modified: info.modified().ok() };
        file.check_size()?;
        Ok(file)
    }

    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn check_size(&self) -> Result<(), TransferError> {
        if self.size() > Self::MAX_SEND_BYTES {
            return Err(TransferError::File(format!("{} is too large to send: the limit is 4 GB.", self.name)));
        }
        Ok(())
    }
}

/// How far a transfer is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TransferProgress {
    /// The current file; empty until a receiver has been told a name.
    pub file_name: String,
    /// Counts from 0.
    pub file_index: usize,
    /// When receiving, the number of files so far, as the sender does not say how many there will be.
    pub file_count: usize,
    /// Bytes of the current file that have been transferred. For text, lines.
    pub bytes: u64,
    /// Size of the current file, if known. For text, its lines.
    pub total: Option<u64>,
    /// Blocks that had to be repeated.
    pub errors: u32,
    /// For example "Waiting for sender…".
    pub status: &'static str,
}

impl TransferProgress {
    /// Between 0 and 1, when the size is known.
    pub fn fraction(&self) -> Option<f64> {
        let total = self.total.filter(|&total| total > 0)?;
        Some((self.bytes as f64 / total as f64).min(1.0))
    }
}

/// What to transfer.
#[derive(Clone, Debug)]
pub enum TransferJob {
    /// Files to send, in order.
    Send(Vec<TransferFile>),
    /// Receive into this folder, which is made if it does not exist.
    Receive { folder: PathBuf },
}

/// How a transfer ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferOutcome {
    pub result: Result<(), TransferError>,
    /// The files received, in order. After an error these are the ones that arrived completely before it.
    pub saved: Vec<PathBuf>,
    /// Names of the files the receiver did not take, in order. Only ZMODEM has this: a receiver can refuse a file,
    /// and `rz` without `-y` does so when it has one of that name already. It is not an error, so `result` can be
    /// `Ok` although nothing was sent: tell the user.
    pub skipped: Vec<String>,
    /// Size of the files that went across completely.
    pub bytes: u64,
}

/// Runs a transfer. Blocks until it has ended: call it on a thread of its own, and end it early with
/// [`TransferChannel::cancel`].
///
/// `on_progress` is called on this thread, after every block, so it should only hand the value on. Received files
/// are saved one by one as they complete, under names made safe for every system and never over an existing
/// file. After a failure on this side the other side is told to stop.
pub fn run(
    protocol: TransferProtocol,
    job: TransferJob,
    options: &TransferOptions,
    channel: &TransferChannel,
    on_progress: &mut dyn FnMut(&TransferProgress),
) -> TransferOutcome {
    run_with_budget(protocol, job, options, ReceiveBudget::default(), channel, on_progress)
}

fn run_with_budget(
    protocol: TransferProtocol,
    job: TransferJob,
    options: &TransferOptions,
    budget: ReceiveBudget,
    channel: &TransferChannel,
    on_progress: &mut dyn FnMut(&TransferProgress),
) -> TransferOutcome {
    let mut reporter = Reporter::new(on_progress);
    let mut saved = Vec::new();
    let result = match job {
        TransferJob::Send(files) => send(protocol, &files, options, channel, &mut reporter),
        TransferJob::Receive { folder } => {
            receive(protocol, &folder, options, budget, channel, &mut reporter, &mut saved)
        }
    };
    channel.end(match &result {
        Ok(()) | Err(TransferError::RemoteCancelled | TransferError::LinkLost(_)) => b"",
        Err(_) => protocol.cancel_sequence(),
    });
    if result.is_ok() {
        reporter.status(match reporter.skipped.len() {
            0 => "Done",
            count if count == reporter.progress.file_count => "Skipped by receiver",
            _ => "Done, some files skipped",
        });
    }
    TransferOutcome { result, saved, skipped: reporter.skipped, bytes: reporter.completed }
}

fn send(
    protocol: TransferProtocol,
    files: &[TransferFile],
    options: &TransferOptions,
    channel: &TransferChannel,
    reporter: &mut Reporter,
) -> Result<(), TransferError> {
    let files = if protocol.allows_multiple_files() { files } else { &files[..files.len().min(1)] };
    if files.is_empty() {
        return Err(TransferError::File("There is no file to send.".into()));
    }
    for file in files {
        file.check_size()?;
    }
    reporter.progress.file_count = files.len();
    match protocol {
        TransferProtocol::Text => text::send(files, options.text, channel, reporter),
        TransferProtocol::Raw => text::send_raw(files, channel, reporter),
        TransferProtocol::Xmodem => xymodem::send_xmodem(&files[0], options, channel, reporter),
        TransferProtocol::Ymodem => xymodem::send_ymodem(files, options, channel, reporter),
        TransferProtocol::Zmodem => zmodem::send(files, channel, reporter),
    }
}

fn receive(
    protocol: TransferProtocol,
    folder: &Path,
    options: &TransferOptions,
    budget: ReceiveBudget,
    channel: &TransferChannel,
    reporter: &mut Reporter,
    saved: &mut Vec<PathBuf>,
) -> Result<(), TransferError> {
    // A folder that cannot be used is better known before the device sends anything.
    fs::create_dir_all(folder)
        .map_err(|error| TransferError::File(format!("Could not create the folder {}: {error}.", folder.display())))?;
    let mut keep = |file: TransferFile| {
        saved.push(save_file(&file, folder)?);
        Ok(())
    };
    match protocol {
        TransferProtocol::Text | TransferProtocol::Raw => {
            Err(TransferError::Protocol(format!("{} cannot receive files", protocol.label())))
        }
        TransferProtocol::Xmodem => {
            let name = format!("xmodem-{}.bin", jiff::Zoned::now().strftime("%Y%m%d-%H%M%S"));
            xymodem::receive_xmodem(name, options, budget, channel, reporter, &mut keep)
        }
        TransferProtocol::Ymodem => xymodem::receive_ymodem(budget, channel, reporter, &mut keep),
        TransferProtocol::Zmodem => zmodem::receive(budget, channel, reporter, &mut keep),
    }
}

/// Where a receiver puts each file once it is complete, before it confirms the file to the sender.
type Keep<'a> = dyn FnMut(TransferFile) -> Result<(), TransferError> + 'a;

/// Keeps the progress and passes it on.
struct Reporter<'a> {
    progress: TransferProgress,
    /// Size of the files that are done.
    completed: u64,
    /// Names of the files the receiver refused.
    skipped: Vec<String>,
    on_progress: &'a mut dyn FnMut(&TransferProgress),
}

impl<'a> Reporter<'a> {
    fn new(on_progress: &'a mut dyn FnMut(&TransferProgress)) -> Self {
        Self { progress: TransferProgress::default(), completed: 0, skipped: Vec::new(), on_progress }
    }

    fn report(&mut self) {
        (self.on_progress)(&self.progress);
    }

    fn status(&mut self, status: &'static str) {
        self.progress.status = status;
        self.report();
    }

    fn begin_file(&mut self, index: usize, name: &str, total: Option<u64>, status: &'static str) {
        self.progress.file_index = index;
        self.progress.file_count = self.progress.file_count.max(index + 1);
        self.progress.file_name = name.to_owned();
        self.progress.bytes = 0;
        self.progress.total = total;
        self.status(status);
    }

    fn at(&mut self, bytes: usize) {
        self.progress.bytes = bytes as u64;
        self.report();
    }

    fn error(&mut self) {
        self.progress.errors = self.progress.errors.saturating_add(1);
        self.report();
    }
}

/// How much a sender may still give us. A file is held in memory until it is complete, and a device can start a
/// transfer by itself, so both a file and a whole batch are limited.
struct ReceiveBudget {
    limit: u64,
    /// What the files of this batch have used so far.
    used: u64,
}

impl Default for ReceiveBudget {
    fn default() -> Self {
        Self::new(Self::LIMIT)
    }
}

impl ReceiveBudget {
    const LIMIT: u64 = 256 << 20;

    /// What each file counts for besides its data and name, so that a batch of empty files ends as well.
    const FILE_OVERHEAD: u64 = 4 << 10;

    fn new(limit: u64) -> Self {
        Self { limit, used: 0 }
    }

    /// Refuses a file whose header declares more than there is room for, or that comes when the batch is full.
    fn check_declared(&self, declared: Option<u64>) -> Result<(), TransferError> {
        self.check_room(declared.unwrap_or(0))
    }

    /// Refuses a file of which `received` bytes have arrived, when there is no room for them or when they are more
    /// than `slack` over the declared size.
    fn check_received(&self, received: usize, declared: Option<u64>, slack: u64) -> Result<(), TransferError> {
        let received = received as u64;
        // The declared size can be any number, so nothing is added to it.
        if declared.is_some_and(|declared| received.saturating_sub(slack) > declared) {
            return Err(TransferError::TooLarge("file larger than the declared size".into()));
        }
        self.check_room(received)
    }

    fn check_room(&self, size: u64) -> Result<(), TransferError> {
        if self.limit.checked_sub(self.used).is_some_and(|room| size <= room) {
            return Ok(());
        }
        let what = if size > self.limit { "file" } else { "batch" };
        let limit = match self.limit {
            limit if limit % (1 << 20) == 0 => format!("{} MB", limit >> 20),
            limit => format!("{limit}-byte"),
        };
        Err(TransferError::TooLarge(format!("{what} exceeds the {limit} receive limit")))
    }

    fn add(&mut self, file: &TransferFile) {
        self.used += file.size() + file.name.len() as u64 + Self::FILE_OVERHEAD;
    }
}
