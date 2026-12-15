//! A file transfer as the user sees it: what was asked for, how far it is, and how it ended.

use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use baudfox_core::transfer::{TransferChannel, TransferOutcome, TransferProgress, TransferProtocol};

use crate::format::{byte_count, home_relative, rate, without_code};
use crate::hex::Direction;

/// What to transfer.
#[derive(Clone, Debug)]
pub enum TransferRequest {
    Send(Vec<PathBuf>),
    /// Clipboard text that is sent line by line, waiting for the device. It leaves no notices.
    Paste(String),
    Receive {
        folder: PathBuf,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// What was done, for the user.
    Succeeded(String),
    Failed(String),
}

/// A file transfer that runs or has ended.
pub struct Transfer {
    pub(crate) id: u64,
    pub protocol: TransferProtocol,
    pub direction: Direction,
    pub progress: TransferProgress,
    /// `None` while it runs.
    pub outcome: Option<Outcome>,
    /// The files that were received.
    pub saved: Vec<PathBuf>,
    pub(crate) paste: bool,
    pub(crate) folder: Option<PathBuf>,
    pub(crate) started: Instant,
    pub(crate) channel: TransferChannel,
    pub(crate) thread: Option<JoinHandle<()>>,
}

impl Transfer {
    pub fn is_running(&self) -> bool {
        self.outcome.is_none()
    }

    /// "Sending · YMODEM".
    pub fn title(&self) -> String {
        let verb = if self.direction == Direction::Sent { "Sending" } else { "Receiving" };
        format!("{verb} · {}", baudfox_core::settings::Choice::label(self.protocol))
    }

    /// How fast it goes, once that can be told. Text is counted in lines.
    pub fn speed(&self) -> Option<String> {
        let time = self.started.elapsed();
        (time > Duration::from_millis(200) && self.progress.bytes > 0 && self.protocol != TransferProtocol::Text)
            .then(|| rate(self.progress.bytes, time))
    }

    /// Whether the line belongs to the protocol, so that nothing else may be sent.
    pub(crate) fn owns_line(&self) -> bool {
        self.is_running() && self.protocol.uses_input()
    }
}

/// How a finished transfer is told to the user.
pub(crate) fn describe(transfer: &Transfer, ended: &TransferOutcome) -> Outcome {
    let time = transfer.started.elapsed();
    let folder = transfer.folder.as_deref().map(home_relative).unwrap_or_default();
    let skipped = match &ended.skipped[..] {
        [] => None,
        [one] => Some(format!("The device skipped {one}. It may already have a file of that name.")),
        many => Some(format!("The device skipped {}. It may already have files of those names.", many.join(", "))),
    };
    if let Err(error) = &ended.result {
        let mut text = without_code(error);
        let saved = match &ended.saved[..] {
            [] => None,
            [one] => Some(format!("The file received before that was saved: {} in {folder}.", name(one))),
            many => Some(format!("{} files received before that were saved in {folder}.", many.len())),
        };
        for more in saved.iter().chain(&skipped) {
            text.push(' ');
            text.push_str(more);
        }
        return Outcome::Failed(text);
    }
    let size = format!("{}, {}", byte_count(ended.bytes), rate(ended.bytes, time));
    let done = match (transfer.direction, transfer.progress.file_count) {
        (Direction::Received, _) => match &ended.saved[..] {
            [] => return Outcome::Failed("The sender had no files to send.".into()),
            [one] => format!("Received {} ({size}) in {folder}", name(one)),
            many => format!("Received {} files ({size}) in {folder}", many.len()),
        },
        (Direction::Sent, count) => {
            let sent = count.saturating_sub(ended.skipped.len());
            match (sent, &skipped) {
                (0, Some(skipped)) => return Outcome::Failed(format!("Nothing was sent. {skipped}")),
                (0 | 1, _) if transfer.protocol == TransferProtocol::Text => match transfer.progress.bytes {
                    1 => "Sent 1 line".into(),
                    lines => format!("Sent {lines} lines"),
                },
                (0 | 1, None) => format!("Sent {} ({size})", transfer.progress.file_name),
                (1, Some(_)) => format!("Sent 1 file ({size})"),
                (sent, _) => format!("Sent {sent} files ({size})"),
            }
        }
    };
    Outcome::Succeeded(match skipped {
        Some(skipped) => format!("{done}. {skipped}"),
        None => done,
    })
}

fn name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}
