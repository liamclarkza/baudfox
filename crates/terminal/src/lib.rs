//! The terminal of a session, without any drawing: emulation, scrollback, selection, search, the
//! app's own notices, what each key sends, and a journal from which the history can be shown again
//! with other settings.
//!
//! [`Terminal`] takes received bytes with [`Terminal::feed`] and gives a painter a [`Snapshot`] of
//! what is on screen. Nothing here starts a thread or waits for anything; a `Terminal` can be kept
//! wherever it is used, and moved to another thread.

mod journal;
mod keys;
mod links;
mod notice;
mod outbox;
mod reflow;
mod search;
mod selection;
mod snapshot;
mod style;
mod terminal;
mod text;

#[cfg(test)]
mod stress;

pub use journal::{Journal, Receiver};
pub use keys::{Key, KeyModifiers, KeyOptions, key_bytes, paste_bytes};
pub use outbox::Events;
pub use search::{InvalidPattern, SearchOptions, SearchStatus};
pub use selection::{CellPosition, SelectionKind};
pub use snapshot::{Cursor, DeviceColors, Line, Link, LinkSpan, NoticeBlock, Run, ScrollPosition, Snapshot};
pub use style::{Color, CursorShape, Palette, Rgb, Style, Underline};
pub use terminal::{MIN_COLUMNS, Modes, Terminal};
