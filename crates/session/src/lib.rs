//! A session is everything about one device: the connection and getting it back after a loss, the terminal and what
//! it showed, the log, the hex view and file transfers. Nothing here draws, so all of it is tested without a window.
//!
//! [`Session`] lives on one thread, the interface's. Other threads leave messages for it and wake the host, which
//! calls [`Session::update`]; the host also calls it at [`Session::next_deadline`].

mod connector;
#[cfg(feature = "fake")]
pub mod fake;
mod format;
mod hex;
mod log_name;
mod ports_list;
mod queue;
mod session;
mod transfer;

pub use connector::{Connection, Connector, SystemConnector};
pub use format::{byte_count, home_relative, rate};
pub use hex::{Direction, HexEntry, HexLog};
pub use ports_list::{Entry, Group, GroupKind, auto_name, entries, groups, port_label};
pub use session::{Problem, SentItem, Session, SessionOptions, Sounds, State};
pub use transfer::{Outcome, Transfer, TransferRequest};
