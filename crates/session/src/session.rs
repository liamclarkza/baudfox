//! One device's session.

use std::mem;
use std::path::Path;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use baudfox_core::ble::CancelToken;
use baudfox_core::logger::{LogError, LogFormat, SessionLogger, TextLogOptions, file_name, local_timestamp};
use baudfox_core::ports::{BleProfile, Port, PortKind};
use baudfox_core::rx::{RxProcessor, TimestampFormatter};
use baudfox_core::send;
use baudfox_core::settings::{
    Choice as _, LineEnding, LineSettings, Profile, SendMode, SessionSettings, TerminalSettings, TextPacing,
    TimestampMode,
};
use baudfox_core::store::{Preferences, RememberedBleDevice, SettingsStore};
use baudfox_core::transfer::{
    self, TransferChannel, TransferFile, TransferJob, TransferOptions, TransferOutcome, TransferProgress,
    TransferProtocol, ZmodemDetector,
};
use baudfox_core::transport::{ModemStatus, Transport, TransportError};
use baudfox_terminal::{Journal, Key, KeyModifiers, KeyOptions, Palette, Receiver, Terminal, key_bytes, paste_bytes};

use crate::connector::{Connection, Connector};
use crate::format::{home_relative, without_code};
use crate::hex::{Direction, HexLog};
use crate::log_name::LogName;
use crate::queue::{Message, Queue};
use crate::transfer::{Outcome, Transfer, TransferRequest, describe};

/// The terminal's size until it is first laid out.
const FIRST_SIZE: (usize, usize) = (80, 24);

/// After a device is back its driver gets a moment before the port is opened.
const SETTLE: Duration = Duration::from_millis(250);
const RETRY: Duration = Duration::from_millis(500);
const RETRIES: u32 = 6;
/// How often a Bluetooth LE device that went away is tried, counted from the end of the last try.
const BLE_RETRY: Duration = Duration::from_secs(3);
/// How often a path is looked at for the device to be back there.
const LOOK: Duration = Duration::from_secs(2);
const SLOW_LOOK: Duration = Duration::from_secs(10);
/// A connection that is lost sooner than this would be opened again and again.
const SHORT_LIVED: Duration = Duration::from_secs(5);

/// How long a transfer stays on the screen after it has ended.
const SHOW_SUCCESS: Duration = Duration::from_secs(4);
const SHOW_FAILURE: Duration = Duration::from_secs(8);

/// How long a cancelled transfer may hold up closing the port.
const FAREWELL: Duration = Duration::from_millis(2500);

const LONG_BREAK: Duration = Duration::from_millis(3500);
const HISTORY: usize = 200;

const NOT_CONNECTED: &str = "Not connected. Connect to the device to send.";
const TRANSFER_RUNNING: &str = "A file transfer is using the port. Wait for it to finish, or cancel it.";
const NO_BREAK: &str = "A break can only be sent on a serial port. Bluetooth LE has no break signal.";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Closed,
    Connecting,
    Open,
    /// The device went away, and is connected again when it returns.
    Waiting,
    Failed(String),
}

impl State {
    /// Whether the connection is there or on its way, so that the user's next step would be to end it.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Connecting | Self::Open | Self::Waiting)
    }
}

/// Something the user should know that is not a lost or failed connection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Something could not be sent. Goes away once sending works.
    Refused(String),
    /// The port did not take new line settings.
    Settings(String),
    Log(String),
}

impl Problem {
    pub fn text(&self) -> &str {
        let (Self::Refused(text) | Self::Settings(text) | Self::Log(text)) = self;
        text
    }
}

/// One entry of the send bar's history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentItem {
    pub text: String,
    pub hex: bool,
}

/// Sounds to make, taken by the host after each call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sounds {
    /// The device rang its bell.
    pub bell: bool,
    /// Something the user did was refused.
    pub refusal: bool,
}

/// What a session is made of.
pub struct SessionOptions {
    pub port: Port,
    /// What the port is called while the user has given it no name.
    pub auto_name: String,
    pub store: Arc<SettingsStore>,
    pub connector: Arc<dyn Connector>,
}

enum Link {
    Closed,
    Opening(CancelToken),
    Open(Arc<dyn Transport>),
}

struct Log {
    id: u64,
    logger: Arc<SessionLogger>,
    paused: bool,
    name: LogName,
}

pub struct Session {
    identity: String,
    port: Port,
    auto_name: String,
    store: Arc<SettingsStore>,
    connector: Arc<dyn Connector>,
    queue: Arc<Queue>,

    state: State,
    link: Link,
    /// Counts connections, transfers and logs, so that late messages about old ones are told apart.
    next_id: u64,
    link_id: u64,
    /// Opens and closes the port in the order they were asked for, each on a thread that waits for the one before.
    worker: Option<JoinHandle<()>>,
    connected_at: Option<Instant>,
    /// What the port was last opened with, or asked to change to.
    line_in_use: LineSettings,
    /// Whether the port is in the list of ports, as the host last said. Not for ports opened by their path.
    listed: bool,
    /// The device was plugged in again before its loss was noticed.
    came_back: bool,
    /// Set while connecting again after a loss: how many tries have failed.
    retry: Option<u32>,
    retry_at: Option<Instant>,
    look_at: Option<Instant>,

    settings: SessionSettings,
    modem: ModemStatus,
    received: u64,
    sent: u64,
    problem: Option<Problem>,
    sounds: Sounds,

    terminal: Terminal,
    journal: Journal,
    rx: Rx,
    scrollback: usize,

    hex: HexLog,
    line_history: Vec<String>,
    send_history: Vec<SentItem>,

    transfer: Option<Transfer>,
    dismiss_at: Option<Instant>,
    transfer_options: TransferOptions,
    zmodem: ZmodemDetector,

    log: Option<Log>,
    /// Logs that are still being written to the end.
    closing_logs: Vec<JoinHandle<()>>,
}

impl Session {
    /// `wake` is called from other threads when there is something to [`Session::update`].
    pub fn new(options: SessionOptions, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let SessionOptions { port, auto_name, store, connector } = options;
        let identity = port.identity();
        let settings = store.settings(&identity);
        let preferences = store.preferences();
        let scrollback = preferences.scrollback as usize;
        let now = SystemTime::now();
        let mut session = Self {
            terminal: Terminal::new(FIRST_SIZE.0, FIRST_SIZE.1, scrollback),
            journal: Journal::new(scrollback, now),
            rx: Rx(RxProcessor::new(settings.terminal.clone(), now)),
            scrollback,
            identity,
            port,
            auto_name,
            store,
            connector,
            queue: Queue::new(wake),
            state: State::Closed,
            link: Link::Closed,
            next_id: 0,
            link_id: 0,
            worker: None,
            connected_at: None,
            line_in_use: settings.line.clone(),
            listed: true,
            came_back: false,
            retry: None,
            retry_at: None,
            look_at: None,
            settings,
            modem: ModemStatus::default(),
            received: 0,
            sent: 0,
            problem: None,
            sounds: Sounds::default(),
            hex: HexLog::default(),
            line_history: Vec::new(),
            send_history: Vec::new(),
            transfer: None,
            dismiss_at: None,
            transfer_options: TransferOptions::default(),
            zmodem: ZmodemDetector::default(),
            log: None,
            closing_logs: Vec::new(),
        };
        session.preferences_changed(&preferences);
        session
    }

    // MARK: What the interface shows

    pub fn identity(&self) -> &str {
        &self.identity
    }

    pub fn port(&self) -> &Port {
        &self.port
    }

    /// The name the user gave the device, or else the port's own.
    pub fn name(&self) -> String {
        self.friendly_name().unwrap_or_else(|| self.auto_name.clone())
    }

    pub fn friendly_name(&self) -> Option<String> {
        self.store.device(&self.identity).and_then(|device| device.friendly_name)
    }

    pub fn auto_name(&self) -> &str {
        &self.auto_name
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    pub fn is_open(&self) -> bool {
        self.state == State::Open
    }

    pub fn settings(&self) -> &SessionSettings {
        &self.settings
    }

    pub fn modem(&self) -> ModemStatus {
        self.modem
    }

    /// False for Bluetooth LE, which has no line settings, control lines or break.
    pub fn supports_line_control(&self) -> bool {
        !self.port.is_bluetooth_le()
    }

    /// Bytes received and sent.
    pub fn counts(&self) -> (u64, u64) {
        (self.received, self.sent)
    }

    pub fn problem(&self) -> Option<&Problem> {
        self.problem.as_ref()
    }

    pub fn dismiss_problem(&mut self) {
        self.problem = None;
    }

    pub fn terminal(&self) -> &Terminal {
        &self.terminal
    }

    /// For scrolling, selecting, searching and resizing.
    pub fn terminal_mut(&mut self) -> &mut Terminal {
        &mut self.terminal
    }

    pub fn hex(&self) -> &HexLog {
        &self.hex
    }

    pub fn clear_hex(&mut self) {
        self.hex.clear();
    }

    /// Lines sent from the line input, oldest first.
    pub fn line_history(&self) -> &[String] {
        &self.line_history
    }

    /// What was sent from the send bar, oldest first.
    pub fn send_history(&self) -> &[SentItem] {
        &self.send_history
    }

    pub fn transfer(&self) -> Option<&Transfer> {
        self.transfer.as_ref()
    }

    /// The options of the next transfer, which are those of the last.
    pub fn transfer_options(&self) -> &TransferOptions {
        &self.transfer_options
    }

    pub fn log_file(&self) -> Option<&Path> {
        self.log.as_ref().map(|log| log.logger.path())
    }

    pub fn log_is_paused(&self) -> bool {
        self.log.as_ref().is_some_and(|log| log.paused)
    }

    pub fn take_sounds(&mut self) -> Sounds {
        mem::take(&mut self.sounds)
    }

    // MARK: Time

    /// When [`Session::update`] has something to do even if nothing arrives.
    pub fn next_deadline(&self) -> Option<Instant> {
        [self.retry_at, self.look_at, self.dismiss_at].into_iter().flatten().min()
    }

    /// Takes in what other threads have left, and does what is due.
    pub fn update(&mut self, now: Instant) {
        for message in self.queue.take() {
            self.handle(message);
        }
        if self.retry_at.take_if(|at| *at <= now).is_some() && self.state == State::Waiting {
            self.open();
        }
        if self.look_at.take_if(|at| *at <= now).is_some() && self.state == State::Waiting {
            // Another device can get the path of a lost one, so for those that are listed the path alone says nothing.
            let is_back = if self.is_listed_kind() { self.listed } else { self.connector.is_present(&self.port) };
            if is_back {
                self.start_retrying(now);
            } else {
                self.look_at = Some(now + LOOK);
            }
        }
        if self.dismiss_at.take_if(|at| *at <= now).is_some() {
            self.dismiss_transfer();
        }
    }

    fn handle(&mut self, message: Message) {
        match message {
            Message::Opened { link, result } if link == self.link_id => match result {
                Ok(connection) => self.opened(connection),
                Err(error) => self.open_failed(&error),
            },
            Message::Received { link, at, bytes, for_terminal } if link == self.link_id => {
                self.receive(&bytes, at, for_terminal);
            }
            Message::Unread { link, at, bytes } if link == self.link_id => self.show_unread(&bytes, at),
            Message::Modem { link, status } if link == self.link_id => self.modem = status,
            Message::Lost { link, reason } if link == self.link_id => self.lost(reason),
            Message::Sent { link, count, shown } if link == self.link_id => {
                self.sent += count;
                self.hex.push(Direction::Sent, &shown, SystemTime::now());
            }
            Message::Progress { transfer, progress } => {
                if let Some(current) = self.transfer.as_mut().filter(|current| current.id == transfer) {
                    current.progress = progress;
                }
            }
            Message::TransferEnded { transfer, outcome } => self.transfer_ended(transfer, &outcome),
            Message::LogFailed { log, error } if self.log.as_ref().is_some_and(|current| current.id == log) => {
                self.log = None;
                self.log_failed(&error);
            }
            Message::LogClosed { failure: Some(error), .. } => self.log_failed(&error),
            Message::LogClosed { path, failure: None } => self.notice(&format!("Log saved: {}", home_relative(&path))),
            // About a connection or a log that was given up since.
            Message::Opened { .. }
            | Message::Received { .. }
            | Message::Unread { .. }
            | Message::Modem { .. }
            | Message::Lost { .. }
            | Message::Sent { .. }
            | Message::LogFailed { .. } => (),
        }
    }

    fn new_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    // MARK: Connection

    /// Opens the port, unless it is open or being opened.
    pub fn connect(&mut self) {
        if matches!(self.link, Link::Closed) {
            self.stop_waiting();
            self.state = State::Connecting;
            self.open();
        }
    }

    fn open(&mut self) {
        let id = self.new_id();
        self.switch_to(id);
        let cancel = CancelToken::new();
        self.link = Link::Opening(cancel.clone());
        let (connector, queue) = (self.connector.clone(), self.queue.clone());
        let (port, name, line) = (self.port.clone(), self.name(), self.settings.line.clone());
        self.line_in_use = line.clone();
        self.came_back = false;
        self.in_order(move || {
            queue.opened(id, connector.connect(&port, &name, &line, queue.sink(id), &cancel));
        });
    }

    /// From now on only events of this connection count. What came from the one before is taken in first.
    fn switch_to(&mut self, link: u64) {
        for message in self.queue.take_and_switch_to(link) {
            self.handle(message);
        }
        self.link_id = link;
    }

    /// Runs `work` on a thread of its own, after what was given here before.
    fn in_order(&mut self, work: impl FnOnce() + Send + 'static) {
        let previous = self.worker.take();
        self.worker = Some(thread::spawn(move || {
            if let Some(previous) = previous {
                let _ = previous.join();
            }
            work();
        }));
    }

    fn opened(&mut self, connection: Connection) {
        self.link = Link::Open(connection.transport);
        self.stop_waiting();
        self.state = State::Open;
        self.problem = None;
        self.connected_at = Some(Instant::now());
        self.zmodem = ZmodemDetector::default();
        self.remember_profile(connection.profile);
        self.restart_timestamps();
        self.notice(&format!("Connected to {}", connection.description));
        self.note(|| format!("connected {}", local_timestamp(SystemTime::now())));
        // They may have been changed while the port was being opened.
        self.apply_line();
        if self.log.is_none() && self.store.preferences().auto_log {
            self.start_log();
        }
    }

    /// Keeps the service that a Bluetooth LE device turned out to use, for the list and for the next time.
    fn remember_profile(&mut self, found: Option<BleProfile>) {
        if let PortKind::BluetoothLe { id, name, profile } = &mut self.port.kind
            && found.is_some()
            && *profile != found
        {
            *profile = found;
            self.store.remember_ble_device(RememberedBleDevice {
                id: id.clone(),
                name: name.clone(),
                profile: profile.clone(),
            });
        }
    }

    fn open_failed(&mut self, error: &TransportError) {
        self.link = Link::Closed;
        let now = Instant::now();
        if let Some(failed) = self.retry {
            if self.port.is_bluetooth_le() {
                self.retry_at = Some(now + BLE_RETRY);
                return;
            }
            if failed < RETRIES {
                self.retry = Some(failed + 1);
                self.retry_at = Some(now + RETRY);
                return;
            }
            if matches!(error, TransportError::NotFound(_)) {
                // It was back for a moment only. The wait goes on.
                self.retry = None;
                self.look_at = Some(now + LOOK);
                return;
            }
            self.notice(&format!("Reconnect failed: {}", without_code(error)));
        }
        self.stop_waiting();
        self.state = State::Failed(without_code(error));
    }

    fn lost(&mut self, reason: String) {
        let link = mem::replace(&mut self.link, Link::Closed);
        if let Link::Open(transport) = link {
            // It has closed itself; this waits for that, so that the port is free for the next try.
            self.in_order(move || transport.close());
        }
        self.modem = ModemStatus::default();
        if self.store.preferences().auto_reconnect && self.can_return() {
            self.state = State::Waiting;
            self.notice("Device disconnected. Waiting for it to return…");
            let now = Instant::now();
            if self.port.is_bluetooth_le() {
                self.retry = Some(0);
                self.retry_at = Some(now + BLE_RETRY);
            } else if self.came_back {
                self.start_retrying(now);
            } else {
                // One that fails as soon as it is opened is tried less often.
                self.look_at = Some(now + if self.was_short_lived() { SLOW_LOOK } else { LOOK });
            }
        } else {
            self.notice("Device disconnected");
            self.state = State::Failed(reason);
        }
        self.note(|| format!("device lost {}", local_timestamp(SystemTime::now())));
    }

    /// Whether the port is one that the list of ports tells of.
    fn is_listed_kind(&self) -> bool {
        self.port.usb().is_some()
    }

    /// Whether waiting for a lost device can end with the same device.
    fn can_return(&self) -> bool {
        if self.is_listed_kind() || self.port.is_bluetooth_le() {
            return true;
        }
        // The number of a closed pty goes to the next program that asks for one, often a new shell. A link to a pty is
        // fine.
        !self.port.numbered_pty() && !self.was_short_lived()
    }

    fn was_short_lived(&self) -> bool {
        self.connected_at.is_none_or(|at| at.elapsed() < SHORT_LIVED)
    }

    /// The list of ports changed. Call this before [`Session::device_appeared`].
    pub fn follow_ports(&mut self, ports: &[Port]) {
        self.listed = ports.iter().any(|port| port.identity() == self.identity);
    }

    /// The device is in the list of ports again, perhaps at another path.
    pub fn device_appeared(&mut self, port: Port) {
        self.port = port;
        self.listed = true;
        self.came_back = self.state == State::Open;
        if self.state == State::Waiting && matches!(self.link, Link::Closed) {
            self.start_retrying(Instant::now());
        }
    }

    fn start_retrying(&mut self, now: Instant) {
        self.look_at = None;
        self.retry = Some(0);
        self.retry_at = Some(now + SETTLE);
    }

    fn stop_waiting(&mut self) {
        self.retry = None;
        self.retry_at = None;
        self.look_at = None;
    }

    /// Ends the connection, or the wait for it.
    pub fn disconnect(&mut self) {
        self.cancel_transfer();
        let none = self.new_id();
        self.switch_to(none);
        // What was taken in just now may have started one.
        self.cancel_transfer();
        match mem::replace(&mut self.link, Link::Closed) {
            Link::Closed => (),
            Link::Opening(cancel) => cancel.cancel(),
            Link::Open(transport) => {
                let transfer = self.transfer.as_mut().and_then(|transfer| transfer.thread.take());
                self.in_order(move || {
                    // A cancelled transfer first tells the other side to stop.
                    wait_for(transfer, Instant::now() + FAREWELL);
                    transport.close();
                });
            }
        }
        self.stop_waiting();
        self.modem = ModemStatus::default();
        self.problem = self.problem.take().filter(|problem| matches!(problem, Problem::Log(_)));
        if self.state.is_active() {
            self.notice("Disconnected");
            self.note(|| format!("disconnected {}", local_timestamp(SystemTime::now())));
        }
        self.state = State::Closed;
    }

    pub fn toggle_connection(&mut self) {
        if self.state.is_active() { self.disconnect() } else { self.connect() }
    }

    /// Ends everything, and returns once the log is written and the port is free, or after `limit`. For when the app
    /// quits or the device is forgotten.
    pub fn shut_down(&mut self, limit: Duration) {
        let until = Instant::now() + limit;
        self.disconnect();
        self.close_log();
        for thread in self.closing_logs.drain(..).chain(self.worker.take()) {
            wait_for(Some(thread), until);
        }
    }

    // MARK: Settings

    pub fn set_auto_name(&mut self, name: String) {
        self.auto_name = name;
    }

    /// An empty name gives the port its own back.
    pub fn rename(&mut self, name: &str) {
        let name = name.trim();
        self.store.update_device(&self.identity, |device| {
            device.friendly_name = (!name.is_empty()).then(|| name.to_owned());
        });
    }

    /// Changes the settings, at once and for the next time.
    pub fn update_settings(&mut self, mut new: SessionSettings) {
        let old = mem::replace(&mut self.settings, new.clone());
        if new.terminal != old.terminal {
            self.terminal_settings_changed(&old.terminal);
        }
        if new.line != old.line {
            self.apply_line();
            new.line = self.settings.line.clone();
        }
        self.store.update_device(&self.identity, |device| device.settings = new);
    }

    /// Gives the open port the line settings, if it does not run with them.
    fn apply_line(&mut self) {
        let Link::Open(transport) = &self.link else { return };
        if self.settings.line == self.line_in_use || !transport.supports_line_control() {
            return;
        }
        let wanted = self.settings.line.summary();
        match transport.apply(&self.settings.line) {
            Ok(()) => {
                self.line_in_use = self.settings.line.clone();
                self.notice(&format!("Line settings: {wanted}"));
                self.problem = self.problem.take().filter(|problem| !matches!(problem, Problem::Settings(_)));
            }
            Err(error) => {
                // The port still runs with the old ones, so those are shown and kept.
                let error = without_code(error);
                let kept = self.line_in_use.summary();
                self.notice(&format!("Could not apply {wanted}: {error}"));
                self.problem =
                    Some(Problem::Settings(format!("Could not apply {wanted}: {error} Still using {kept}.")));
                self.settings.line = self.line_in_use.clone();
                let line = self.line_in_use.clone();
                self.store.update_device(&self.identity, |device| device.settings.line = line);
            }
        }
    }

    fn terminal_settings_changed(&mut self, old: &TerminalSettings) {
        let new = self.settings.terminal.clone();
        let rest = self.rx.0.set_settings(new.clone());
        self.terminal.feed(&rest);
        let look = |settings: &TerminalSettings| {
            (settings.timestamps, settings.encoding, settings.emulation, settings.lf_as_crlf, settings.cr_as_crlf)
        };
        if look(&new) != look(old) {
            self.journal.replay(&mut self.terminal, &mut self.rx);
            self.update_log_options();
        }
    }

    pub fn set_baud_rate(&mut self, rate: u32) {
        let mut settings = self.settings.clone();
        settings.line.baud_rate = rate;
        self.update_settings(settings);
    }

    pub fn set_timestamps(&mut self, mode: TimestampMode) {
        let mut settings = self.settings.clone();
        settings.terminal.timestamps = mode;
        self.update_settings(settings);
    }

    pub fn apply_profile(&mut self, profile: &Profile) {
        self.update_settings(profile.settings.clone());
        self.notice(&format!("Applied profile “{}”", profile.name));
    }

    /// The app's preferences changed.
    pub fn preferences_changed(&mut self, preferences: &Preferences) {
        let scrollback = preferences.scrollback as usize;
        if scrollback != self.scrollback {
            self.scrollback = scrollback;
            self.terminal.set_scrollback(scrollback);
            self.journal.set_scrollback(scrollback);
        }
        self.terminal.set_cursor_style(preferences.cursor, preferences.cursor_blink);
    }

    /// The colours the terminal is drawn with, for a device that asks.
    pub fn set_palette(&mut self, palette: Palette) {
        self.terminal.set_palette(palette);
    }

    // MARK: Receiving

    fn receive(&mut self, bytes: &[u8], at: SystemTime, for_terminal: bool) {
        self.received += bytes.len() as u64;
        self.hex.push(Direction::Received, bytes, at);
        // The blocks of a transfer are no text.
        if let Some(log) = self.log.as_ref().filter(|log| for_terminal || log.logger.format() == LogFormat::Raw) {
            log.logger.received(bytes.to_vec(), at);
        }
        if for_terminal {
            self.show(bytes, at);
        }
    }

    fn show_unread(&mut self, bytes: &[u8], at: SystemTime) {
        if let Some(log) = self.log.as_ref().filter(|log| log.logger.format() == LogFormat::Text) {
            log.logger.received(bytes.to_vec(), at);
        }
        self.show(bytes, at);
    }

    /// Puts received bytes in the terminal.
    fn show(&mut self, bytes: &[u8], at: SystemTime) {
        let shown = self.rx.0.process(bytes, at);
        self.terminal.feed(&shown);
        self.journal.received(bytes, at);
        self.answer_device();
        let idle = self.transfer.as_ref().is_none_or(|transfer| !transfer.is_running());
        if idle && self.zmodem.feed(bytes) && self.store.preferences().auto_zmodem {
            self.notice("ZMODEM sender detected. Receiving its files…");
            let folder = self.store.preferences().receive_folder_or_default();
            let options = self.transfer_options.clone();
            self.start_transfer(TransferProtocol::Zmodem, TransferRequest::Receive { folder }, options);
        }
    }

    /// Sends the terminal's answers to what the device asked it, and takes its bell.
    fn answer_device(&mut self) {
        let events = self.terminal.take_events();
        self.sounds.bell |= events.bell;
        let answers = self.terminal.take_answers();
        if !answers.is_empty()
            && let Link::Open(transport) = &self.link
            && !self.transfer.as_ref().is_some_and(Transfer::owns_line)
        {
            transport.write(&answers);
            self.sent += answers.len() as u64;
            self.hex.push(Direction::Sent, &answers, SystemTime::now());
        }
    }

    /// Shows a message of the app in the terminal, apart from what the device sent.
    pub fn notice(&mut self, text: &str) {
        let line_end = self.rx.0.force_line_break();
        self.terminal.feed(&line_end);
        self.terminal.notice(text);
        self.journal.notice(text);
    }

    // MARK: Sending

    /// A key pressed in the terminal. Returns whether the key means something to a device. `alt_is_meta` makes Alt send
    /// an escape first where the keyboard has characters of its own there.
    pub fn press(&mut self, key: Key<'_>, modifiers: KeyModifiers, alt_is_meta: bool) -> bool {
        let options = KeyOptions::new(&self.settings.terminal, alt_is_meta);
        let Some(bytes) = key_bytes(key, modifiers, self.terminal.modes(), &options) else { return false };
        // In line mode, what is typed belongs in the line's field.
        if self.settings.terminal.send_mode == SendMode::Interactive {
            let bytes = send::transcode(&bytes, self.settings.terminal.encoding).into_owned();
            if self.transmit(&bytes) {
                self.terminal.scroll_to_bottom();
            }
        }
        true
    }

    /// Sends clipboard text as if typed. Several lines go one by one if the settings say to wait for the echo.
    pub fn paste(&mut self, text: &str) {
        let settings = self.settings.terminal.clone();
        let several_lines = text.trim_end_matches(['\r', '\n']).contains(['\r', '\n']);
        if settings.text_pacing == TextPacing::WaitForEcho && several_lines {
            let mut options = self.transfer_options.clone();
            options.text.line_ending = settings.return_key;
            options.text.pacing = TextPacing::WaitForEcho;
            options.text.encoding = settings.encoding;
            self.begin_transfer(TransferProtocol::Text, TransferRequest::Paste(text.to_owned()), options);
            return;
        }
        let bytes = paste_bytes(text, self.terminal.modes(), settings.return_key);
        let bytes = send::transcode(&bytes, settings.encoding).into_owned();
        if self.transmit(&bytes) {
            self.terminal.scroll_to_bottom();
        }
    }

    /// Sends a line from the line input. Returns false if it could not be sent; [`Session::problem`] says why.
    pub fn send_line(&mut self, text: &str) -> bool {
        if !text.is_empty() && self.line_history.last().is_none_or(|last| last != text) {
            self.line_history.push(text.to_owned());
            if self.line_history.len() > HISTORY {
                self.line_history.remove(0);
            }
        }
        let settings = &self.settings.terminal;
        let mut bytes = send::encode(text, settings.encoding);
        bytes.extend_from_slice(settings.return_key.bytes());
        self.transmit(&bytes)
    }

    /// Sends from the send bar: text with escapes, or hex bytes. The error is about what was typed.
    pub fn send_string(&mut self, text: &str, hex: bool, ending: Option<LineEnding>) -> Result<bool, send::SendError> {
        let mut bytes = send::parse(text, hex, self.settings.terminal.encoding)?;
        bytes.extend_from_slice(ending.map_or(&[], LineEnding::bytes));
        let item = SentItem { text: text.to_owned(), hex };
        if !text.is_empty() {
            self.send_history.retain(|old| *old != item);
            self.send_history.push(item);
            if self.send_history.len() > HISTORY {
                self.send_history.remove(0);
            }
        }
        Ok(self.transmit(&bytes))
    }

    /// Returns false if the bytes could not be sent, after making that known.
    fn transmit(&mut self, bytes: &[u8]) -> bool {
        if bytes.is_empty() {
            return true;
        }
        let Some(transport) = self.free_line() else { return false };
        transport.write(bytes);
        self.sent += bytes.len() as u64;
        self.hex.push(Direction::Sent, bytes, SystemTime::now());
        if self.settings.terminal.local_echo {
            let shown = self.rx.echoed(bytes);
            self.terminal.feed(&shown);
            self.journal.echoed(bytes);
        }
        true
    }

    /// The open connection, if nothing else is using it. Makes it known if there is none.
    fn free_line(&mut self) -> Option<Arc<dyn Transport>> {
        let refusal = match &self.link {
            Link::Open(_) if self.transfer.as_ref().is_some_and(Transfer::owns_line) => TRANSFER_RUNNING,
            Link::Open(transport) => {
                let transport = transport.clone();
                self.allowed();
                return Some(transport);
            }
            _ => NOT_CONNECTED,
        };
        self.refuse(refusal);
        None
    }

    fn refuse(&mut self, why: &str) {
        self.sounds.refusal = true;
        self.problem = Some(Problem::Refused(why.to_owned()));
    }

    /// Takes back what [`Session::refuse`] said.
    fn allowed(&mut self) {
        self.problem = self.problem.take().filter(|problem| !matches!(problem, Problem::Refused(_)));
    }

    // MARK: Control lines

    pub fn set_dtr(&self, on: bool) {
        self.with_transport(|transport| transport.set_dtr(on));
    }

    pub fn set_rts(&self, on: bool) {
        self.with_transport(|transport| transport.set_rts(on));
    }

    pub fn pulse_dtr(&self) {
        let duration = self.pulse_duration();
        self.with_transport(|transport| transport.pulse_dtr(duration));
    }

    pub fn pulse_rts(&self) {
        let duration = self.pulse_duration();
        self.with_transport(|transport| transport.pulse_rts(duration));
    }

    fn pulse_duration(&self) -> Duration {
        Duration::from_millis(self.store.preferences().pulse_duration_ms.into())
    }

    fn with_transport(&self, act: impl FnOnce(&dyn Transport)) {
        if let Link::Open(transport) = &self.link {
            act(&**transport);
        }
    }

    /// Sends a break. A long one lasts 3.5 seconds and keeps DTR low, which some boards reset on.
    pub fn send_break(&mut self, long: bool) {
        let Some(transport) = self.free_line() else { return };
        if !transport.supports_line_control() {
            self.refuse(NO_BREAK);
            return;
        }
        let duration =
            if long { LONG_BREAK } else { Duration::from_millis(self.store.preferences().break_duration_ms.into()) };
        let ms = duration.as_millis();
        self.notice(&if long {
            format!("Sending long break ({ms} ms, DTR low)")
        } else {
            format!("Sending break ({ms} ms)")
        });
        transport.send_break(duration, long);
    }

    // MARK: File transfer

    pub fn start_transfer(&mut self, protocol: TransferProtocol, request: TransferRequest, options: TransferOptions) {
        self.transfer_options = options.clone();
        self.begin_transfer(protocol, request, options);
    }

    fn begin_transfer(&mut self, protocol: TransferProtocol, request: TransferRequest, options: TransferOptions) {
        let Link::Open(transport) = &self.link else {
            self.refuse(NOT_CONNECTED);
            return;
        };
        if self.transfer.as_ref().is_some_and(Transfer::is_running) {
            self.refuse(TRANSFER_RUNNING);
            return;
        }
        let transport = transport.clone();
        self.allowed();
        let (link, id) = (self.link_id, self.new_id());
        let label = protocol.label();
        let names = match &request {
            TransferRequest::Send(paths) => {
                paths.iter().map(|path| path.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect()
            }
            TransferRequest::Paste(_) => vec!["Clipboard".to_owned()],
            TransferRequest::Receive { .. } => Vec::new(),
        };
        match &request {
            TransferRequest::Send(_) if names.len() > 3 => {
                self.notice(&format!("Sending {} files via {label}…", names.len()))
            }
            TransferRequest::Send(_) => self.notice(&format!("Sending {} via {label}…", names.join(", "))),
            TransferRequest::Receive { .. } => self.notice(&format!("Receiving files via {label}…")),
            TransferRequest::Paste(_) => (),
        }
        let queue = self.queue.clone();
        // Blocks of a protocol would only hide what the device prints.
        let shown = !protocol.uses_input();
        let writer = transport.clone();
        let channel = TransferChannel::new(
            move |bytes| {
                writer.write_blocking(bytes, protocol.is_paced())?;
                let shown = if shown { bytes.to_vec() } else { Vec::new() };
                queue.post(Message::Sent { link, count: bytes.len() as u64, shown });
                Ok(())
            },
            // Frees a write that flow control holds up.
            move || transport.cancel_pending_writes(),
        );
        self.queue.start_transfer(link, channel.clone(), protocol.uses_input());
        self.dismiss_at = None;
        self.transfer = Some(Transfer {
            id,
            protocol,
            direction: if matches!(request, TransferRequest::Receive { .. }) {
                Direction::Received
            } else {
                Direction::Sent
            },
            progress: TransferProgress {
                file_name: names.first().cloned().unwrap_or_default(),
                file_count: names.len(),
                file_index: 0,
                bytes: 0,
                total: None,
                errors: 0,
                status: "Starting…",
            },
            outcome: None,
            saved: Vec::new(),
            paste: matches!(request, TransferRequest::Paste(_)),
            folder: if let TransferRequest::Receive { folder } = &request { Some(folder.clone()) } else { None },
            started: Instant::now(),
            channel: channel.clone(),
            thread: None,
        });
        let queue = self.queue.clone();
        let thread = thread::spawn(move || {
            let outcome = match job(request) {
                Ok(job) => transfer::run(protocol, job, &options, &channel, &mut |progress| {
                    queue.post(Message::Progress { transfer: id, progress: progress.clone() });
                }),
                Err(error) => TransferOutcome { result: Err(error), saved: Vec::new(), skipped: Vec::new(), bytes: 0 },
            };
            queue.end_transfer(id, outcome);
        });
        if let Some(transfer) = &mut self.transfer {
            transfer.thread = Some(thread);
        }
    }

    fn transfer_ended(&mut self, id: u64, ended: &TransferOutcome) {
        let Some(transfer) = self.transfer.as_mut().filter(|transfer| transfer.id == id) else { return };
        let outcome = describe(transfer, ended);
        transfer.outcome = Some(outcome.clone());
        transfer.saved.clone_from(&ended.saved);
        let (label, paste) = (transfer.protocol.label(), transfer.paste);
        let (show, text) = match outcome {
            Outcome::Succeeded(text) => (SHOW_SUCCESS, (!paste).then_some(text)),
            Outcome::Failed(text) => (SHOW_FAILURE, Some(format!("{label} transfer failed: {text}"))),
        };
        self.dismiss_at = Some(Instant::now() + show);
        // The line is free again.
        self.allowed();
        if let Some(text) = text {
            self.notice(&text);
        }
    }

    pub fn cancel_transfer(&self) {
        if let Some(transfer) = &self.transfer {
            transfer.channel.cancel();
        }
    }

    /// Takes a transfer that has ended off the screen.
    pub fn dismiss_transfer(&mut self) {
        if self.transfer.as_ref().is_some_and(|transfer| !transfer.is_running()) {
            self.transfer = None;
            self.dismiss_at = None;
        }
    }

    // MARK: Terminal

    /// Empties the screen. What was on it can be scrolled back to.
    pub fn clear_screen(&mut self) {
        let line_end = self.rx.0.force_line_break();
        self.terminal.feed(&line_end);
        self.terminal.clear_screen();
        self.journal.cleared_screen();
    }

    /// Empties the screen and everything before it, for good.
    pub fn clear_scrollback(&mut self) {
        let line_end = self.rx.0.force_line_break();
        self.terminal.feed(&line_end);
        self.terminal.clear_scrollback();
        self.journal.clear(self.rx.0.origin());
    }

    /// Puts the terminal back in its first state, after a device has left it in a mess.
    pub fn reset_terminal(&mut self) {
        let origin = self.rx.0.origin();
        self.terminal.reset();
        self.rx.restart(origin);
        self.journal.reset(origin);
    }

    /// Elapsed timestamps count from now on.
    pub fn reset_elapsed_timer(&mut self) {
        self.restart_timestamps();
        self.notice("Timestamps count from here");
    }

    fn restart_timestamps(&mut self) {
        let now = SystemTime::now();
        self.rx.0.reset_timestamps(now);
        self.journal.restarted_timestamps(now);
        self.update_log_options();
    }

    pub fn reset_counts(&mut self) {
        (self.received, self.sent) = (0, 0);
    }

    // MARK: Log

    /// Starts writing what is received to a file, named and placed as the preferences say.
    pub fn start_log(&mut self) {
        if self.log.is_some() {
            return;
        }
        let preferences = self.store.preferences();
        let now = SystemTime::now();
        let name = file_name(&preferences.log_file_name, &self.name(), now);
        let name = LogName::reserve(&preferences.log_folder_or_default().join(name));
        let path = name.path().to_owned();
        let id = self.new_id();
        let queue = self.queue.clone();
        let on_error = move |error| queue.post(Message::LogFailed { log: id, error });
        match SessionLogger::start(path, preferences.log_format, self.log_options(), on_error) {
            Ok(logger) => {
                self.problem = self.problem.take().filter(|problem| !matches!(problem, Problem::Log(_)));
                let settings = self.settings.line.summary();
                let started = local_timestamp(now);
                logger.note(if self.supports_line_control() {
                    format!("log started {started}, {} {settings}", self.port.path)
                } else {
                    format!("log started {started}, {}", self.name())
                });
                self.notice(&format!("Logging to {}", home_relative(logger.path())));
                self.log = Some(Log { id, logger: Arc::new(logger), paused: false, name });
            }
            Err(error) => self.log_problem("The log could not be started", &error),
        }
    }

    fn log_options(&self) -> TextLogOptions {
        let settings = &self.settings.terminal;
        TextLogOptions {
            timestamps: TimestampFormatter::new(settings.timestamps, self.rx.0.origin()),
            cr_as_crlf: settings.cr_as_crlf,
            encoding: settings.encoding,
        }
    }

    fn update_log_options(&self) {
        if let Some(log) = &self.log {
            log.logger.set_options(self.log_options());
        }
    }

    /// Adds a line of the app's own to the log.
    fn note(&self, text: impl FnOnce() -> String) {
        if let Some(log) = &self.log {
            log.logger.note(text());
        }
    }

    fn log_failed(&mut self, error: &LogError) {
        self.log_problem("Logging stopped", error);
    }

    fn log_problem(&mut self, what: &str, error: &LogError) {
        let text = format!("{what}: {}", without_code(error));
        self.notice(&text);
        self.problem = Some(Problem::Log(text));
    }

    /// Ends the log. A notice follows once all of it is written.
    pub fn stop_log(&mut self) {
        self.close_log();
    }

    fn close_log(&mut self) {
        let Some(Log { logger, name, .. }) = self.log.take() else { return };
        logger.note(format!("log stopped {}", local_timestamp(SystemTime::now())));
        let queue = self.queue.clone();
        self.closing_logs.retain(|thread| !thread.is_finished());
        self.closing_logs.push(thread::spawn(move || {
            logger.close();
            drop(name);
            queue.post(Message::LogClosed { path: logger.path().to_owned(), failure: logger.failure().cloned() });
        }));
    }

    pub fn toggle_log(&mut self) {
        if self.log.is_some() { self.stop_log() } else { self.start_log() }
    }

    pub fn toggle_log_pause(&mut self) {
        if let Some(log) = &mut self.log {
            log.paused = !log.paused;
            log.logger.set_paused(log.paused);
        }
    }
}

impl Drop for Session {
    /// Lets go of the port without waiting.
    fn drop(&mut self) {
        self.cancel_transfer();
        // A port that is still being opened is then closed as soon as it is open.
        drop(self.queue.take_and_switch_to(u64::MAX));
        match mem::replace(&mut self.link, Link::Closed) {
            Link::Closed => (),
            Link::Opening(cancel) => cancel.cancel(),
            Link::Open(transport) => self.in_order(move || transport.close()),
        }
    }
}

/// Waits for a thread, but not for ever.
fn wait_for(thread: Option<JoinHandle<()>>, until: Instant) {
    let Some(thread) = thread else { return };
    while !thread.is_finished() && Instant::now() < until {
        thread::sleep(Duration::from_millis(2));
    }
}

/// Reads the files to send, which can take a while.
fn job(request: TransferRequest) -> Result<TransferJob, transfer::TransferError> {
    Ok(match request {
        TransferRequest::Send(paths) => {
            TransferJob::Send(paths.iter().map(|path| TransferFile::read(path)).collect::<Result<_, _>>()?)
        }
        TransferRequest::Paste(text) => {
            TransferJob::Send(vec![TransferFile { name: "Clipboard".into(), data: text.into_bytes(), modified: None }])
        }
        TransferRequest::Receive { folder } => TransferJob::Receive { folder },
    })
}

/// The processing between the device and the terminal, as the journal needs it.
struct Rx(RxProcessor);

impl Receiver for Rx {
    fn restart(&mut self, origin: SystemTime) {
        self.0 = RxProcessor::new(self.0.settings().clone(), origin);
    }

    fn received(&mut self, bytes: &[u8], at: SystemTime) -> Vec<u8> {
        self.0.process(bytes, at)
    }

    /// Echo is shown as the device's output would be, but without timestamps.
    fn echoed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let settings = TerminalSettings { timestamps: TimestampMode::Off, ..self.0.settings().clone() };
        RxProcessor::new(settings, self.0.origin()).process(bytes, SystemTime::now())
    }

    fn line_ended(&mut self) -> Vec<u8> {
        self.0.force_line_break()
    }

    fn restart_timestamps(&mut self, origin: SystemTime) {
        self.0.reset_timestamps(origin);
    }
}
