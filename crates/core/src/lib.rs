//! Everything Baudfox does apart from drawing: finding ports, talking to them, moving files,
//! logging, and remembering settings. It builds and is tested on macOS, Windows and Linux.

pub mod ble;
pub mod logger;
pub mod ports;
pub mod rx;
pub mod send;
pub mod serial;
pub mod settings;
pub mod store;
pub mod transfer;
pub mod transport;
