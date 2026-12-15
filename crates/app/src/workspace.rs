//! What the app works on: the ports, the sessions on them, which one is selected, and what is remembered.
//!
//! There is one [`Workspace`], and everything on the screen follows it. It notifies whenever the list of ports, a
//! session or a preference changes.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use baudfox_core::ports::{BleProfile, Port, PortChange, PortKind, PortWatcher};
use baudfox_core::store::{Layout, Preferences, RememberedBleDevice, SettingsStore};
use baudfox_core::transfer::TransferProtocol;
use baudfox_session::{
    Connector, Direction, Entry, Group, GroupKind, Session, SessionOptions, State, auto_name, groups, port_label,
};
use futures::channel::mpsc::unbounded;
use futures::future::{Either, select};
use futures::{FutureExt as _, StreamExt as _};
use gpui_kit::{App, AppContext as _, Context, Entity, Subscription, Task, WeakEntity};

use crate::awake::Awake;
use crate::theme;

/// What beside the terminal is shown for a session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Panes {
    pub hex: bool,
    pub send_bar: bool,
}

struct Opened {
    session: Entity<Session>,
    panes: Panes,
    _driving: Task<()>,
    _follow: Subscription,
}

/// Why a session's driver stops waiting.
enum Wake {
    /// Something arrived for the session.
    Arrived,
    /// The session was changed from the interface, and with it perhaps what is due next.
    Changed,
}

pub struct Workspace {
    store: Arc<SettingsStore>,
    connector: Arc<dyn Connector>,
    preferences: Preferences,
    ports: Vec<Port>,
    watcher: Option<PortWatcher>,
    sessions: BTreeMap<String, Opened>,
    selection: Option<String>,
    filter: String,
    /// What was last sent with, and received with.
    protocols: (TransferProtocol, TransferProtocol),
    /// Whether the computer is to be kept awake, and what does that. It may not be possible.
    wants_awake: bool,
    awake: Option<Awake>,
    _watching: Option<Task<()>>,
}

impl Workspace {
    pub fn new(store: Arc<SettingsStore>, connector: Arc<dyn Connector>, cx: &mut Context<Self>) -> Self {
        let preferences = store.preferences();
        theme::set_appearance(preferences.appearance, cx);
        Self {
            store,
            connector,
            preferences,
            ports: Vec::new(),
            watcher: None,
            sessions: BTreeMap::new(),
            selection: None,
            filter: String::new(),
            protocols: (TransferProtocol::Ymodem, TransferProtocol::Ymodem),
            wants_awake: false,
            awake: None,
            _watching: None,
        }
    }

    /// Follows the ports of this computer from now on.
    pub fn watch_ports(&mut self, cx: &mut Context<Self>) {
        let (send, mut changes) = unbounded();
        match PortWatcher::new(move |change| {
            let _ = send.unbounded_send(change);
        }) {
            Ok(watcher) => self.watcher = Some(watcher),
            Err(error) => log::error!("Ports cannot be watched: {error}"),
        }
        self._watching = Some(cx.spawn(async move |this: WeakEntity<Self>, cx| {
            while let Some(change) = changes.next().await {
                if this.update(cx, |this, cx| this.ports_changed(change, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub fn ports_changed(&mut self, change: PortChange, cx: &mut Context<Self>) {
        self.ports = change.ports;
        let names: Vec<_> = self.sessions.values().map(|opened| opened.session.clone()).collect();
        for session in names {
            let port = session.read(cx).port().clone();
            let name = auto_name(&port, &self.ports);
            session.update(cx, |session, _| {
                session.set_auto_name(name);
                session.follow_ports(&self.ports);
            });
        }
        for port in change.added {
            let identity = port.identity();
            let connects = self.connects_automatically(&identity);
            if let Some(opened) = self.sessions.get(&identity) {
                opened.session.update(cx, |session, cx| {
                    session.device_appeared(port);
                    // Plugging the device in connects it, also after it was disconnected or had failed.
                    if connects && matches!(session.state(), State::Closed | State::Failed(_)) {
                        session.connect();
                    }
                    cx.notify();
                });
            } else if connects && let Some(session) = self.session(&identity, cx) {
                connect(&session, cx);
                if self.selection.is_none() {
                    self.selection = Some(identity);
                }
            }
        }
        cx.notify();
    }

    /// Looks for ports now instead of in a moment.
    pub fn rescan(&self) {
        if let Some(watcher) = &self.watcher {
            watcher.rescan();
        }
    }

    // MARK: The list

    fn entries(&self, cx: &App) -> Vec<Entry> {
        let sessions: Vec<_> = self
            .sessions
            .values()
            .map(|opened| {
                let port = opened.session.read(cx).port();
                // One that is listed is found there. One opened by its path is there if its path is.
                (port, port.usb().is_none() && self.connector.is_present(port))
            })
            .collect();
        baudfox_session::entries(&self.ports, &self.store.ble_devices(), sessions, self.preferences.hide_system_ports)
    }

    /// Whether there is any port to choose, filtered out or not.
    pub fn has_ports(&self, cx: &App) -> bool {
        !self.entries(cx).is_empty()
    }

    /// The list as the sidebar shows it, less what the filter leaves out.
    pub fn groups(&self, cx: &App) -> Vec<Group> {
        let mut groups = groups(&self.entries(cx));
        let filter = self.filter.trim().to_lowercase();
        if !filter.is_empty() {
            let matches = |text: &str| text.to_lowercase().contains(&filter);
            for group in &mut groups {
                if matches(&group.title) || group.detail.as_deref().is_some_and(matches) {
                    continue;
                }
                let kind = group.kind;
                group.entries.retain(|entry| {
                    matches(&self.row_name(entry, kind))
                        || matches(&self.row_detail(entry, kind))
                        || matches(&entry.port.path)
                });
            }
            groups.retain(|group| !group.entries.is_empty());
        }
        groups
    }

    pub fn row_name(&self, entry: &Entry, kind: GroupKind) -> String {
        self.friendly_name(&entry.identity).unwrap_or_else(|| match kind {
            GroupKind::Device => port_label(&entry.port, &self.ports),
            _ => auto_name(&entry.port, &self.ports),
        })
    }

    pub fn row_detail(&self, entry: &Entry, kind: GroupKind) -> String {
        let port = &entry.port;
        match &port.kind {
            PortKind::BluetoothLe { profile, .. } => {
                return profile.as_ref().map_or("UART service: auto-detect".into(), |profile| profile.name.clone());
            }
            PortKind::BluetoothClassic => return "Bluetooth Classic".into(),
            // Its name is the end of its path already.
            PortKind::Other if port.path.starts_with('/') => return port.path.clone(),
            PortKind::Other => return "Serial port".into(),
            PortKind::Usb(_) => (),
        }
        let path = port.short_path();
        let path = path.strip_prefix("cu.").unwrap_or(path);
        match port.chip_family() {
            Some(chip) if kind == GroupKind::Usb => format!("{chip} · {path}"),
            _ => path.to_owned(),
        }
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn set_filter(&mut self, filter: String, cx: &mut Context<Self>) {
        self.filter = filter;
        cx.notify();
    }

    // MARK: Sessions

    /// The session on a port of the list, which is made if there is none yet.
    pub fn session(&mut self, identity: &str, cx: &mut Context<Self>) -> Option<Entity<Session>> {
        if let Some(opened) = self.sessions.get(identity) {
            return Some(opened.session.clone());
        }
        let listed = self.entries(cx).into_iter().find(|entry| entry.identity == identity);
        // A hidden system port can still have been asked for by its path.
        let port = listed
            .map(|entry| entry.port)
            .or_else(|| self.ports.iter().find(|port| port.identity() == identity).cloned())?;
        Some(self.open_session(port, cx))
    }

    fn open_session(&mut self, port: Port, cx: &mut Context<Self>) -> Entity<Session> {
        let identity = port.identity();
        if let Some(opened) = self.sessions.get(&identity) {
            return opened.session.clone();
        }
        let (send, mut woken) = unbounded();
        let options = SessionOptions {
            auto_name: auto_name(&port, &self.ports),
            port,
            store: self.store.clone(),
            connector: self.connector.clone(),
        };
        let arrived = send.clone();
        let session = cx.new(|cx| {
            let mut session = Session::new(options, move || {
                let _ = arrived.unbounded_send(Wake::Arrived);
            });
            session.set_palette(theme::terminal_palette(cx));
            session
        });
        let driven = session.downgrade();
        let driving = cx.spawn(async move |_, cx| {
            loop {
                let Ok(deadline) = driven.read_with(cx, |session, _| session.next_deadline()) else { break };
                // The first wait is for the next thing to happen, and takes in all that has happened by then.
                let wait = deadline.map(|deadline| deadline.saturating_duration_since(Instant::now()));
                let due = match wait {
                    Some(wait) => cx.background_executor().timer(wait).boxed(),
                    None => futures::future::pending().boxed(),
                };
                let update = match select(woken.next(), due).await {
                    Either::Left((None, _)) => break,
                    Either::Left((Some(wake), _)) => {
                        let mut arrived = matches!(wake, Wake::Arrived);
                        while let Ok(wake) = woken.try_recv() {
                            arrived |= matches!(wake, Wake::Arrived);
                        }
                        arrived
                    }
                    Either::Right(_) => true,
                };
                if update
                    && driven
                        .update(cx, |session, cx| {
                            session.update(Instant::now());
                            cx.notify();
                        })
                        .is_err()
                {
                    break;
                }
            }
        });
        let follow = cx.observe(&session, move |this, session, cx| {
            let _ = send.unbounded_send(Wake::Changed);
            // Only the one that is looked at makes sounds, and when they are due.
            if this.selected_session() != Some(&session) {
                session.update(cx, |session, _| session.take_sounds());
            }
            this.follow_sleep(cx);
            cx.notify();
        });
        self.sessions.insert(
            identity,
            Opened { session: session.clone(), panes: Panes::default(), _driving: driving, _follow: follow },
        );
        session
    }

    /// The session on a port, if it has one already.
    pub fn existing_session(&self, identity: &str) -> Option<&Entity<Session>> {
        self.sessions.get(identity).map(|opened| &opened.session)
    }

    pub fn selection(&self) -> Option<&str> {
        self.selection.as_deref()
    }

    pub fn selected_session(&self) -> Option<&Entity<Session>> {
        self.existing_session(self.selection.as_deref()?)
    }

    pub fn select(&mut self, identity: &str, cx: &mut Context<Self>) {
        self.selection = self.session(identity, cx).map(|_| identity.to_owned());
        cx.notify();
    }

    /// Selects the next (1) or previous (-1) port of those the sidebar shows, going round at the ends.
    pub fn select_beside(&mut self, step: isize, cx: &mut Context<Self>) {
        let groups = self.groups(cx);
        let order: Vec<_> = groups.iter().flat_map(|group| &group.entries).map(|entry| &entry.identity).collect();
        let Some(last) = order.len().checked_sub(1) else { return };
        let now =
            self.selection.as_ref().and_then(|selection| order.iter().position(|identity| *identity == selection));
        let next = match now {
            Some(now) => (now as isize + step).rem_euclid(order.len() as isize) as usize,
            None if step > 0 => 0,
            None => last,
        };
        let identity = order[next].clone();
        self.select(&identity, cx);
    }

    /// Selects and connects whatever `typed` names: a listed port, or a path that is not in the list, such as a
    /// pseudo-terminal of QEMU or socat. The error is for the user.
    pub fn open_path(&mut self, typed: &str, cx: &mut Context<Self>) -> Result<Entity<Session>, String> {
        let port = Port::resolve(typed.trim(), &self.ports);
        if !self.connector.is_present(&port) {
            return Err(format!("There is no device at {}.", port.path));
        }
        let session = self.open_session(port, cx);
        self.selection = Some(session.read(cx).identity().to_owned());
        cx.notify();
        Ok(session)
    }

    /// Remembers a Bluetooth LE device, and selects and connects it.
    pub fn open_ble(&mut self, id: &str, name: &str, profile: Option<BleProfile>, cx: &mut Context<Self>) {
        let name = if name.is_empty() { "Bluetooth device" } else { name };
        let device = RememberedBleDevice { id: id.into(), name: name.into(), profile };
        let port = device.port();
        self.store.remember_ble_device(device);
        let session = self.open_session(port.clone(), cx);
        self.selection = Some(port.identity());
        session.update(cx, |session, cx| {
            // Perhaps with another service than last time.
            if !session.state().is_active() {
                session.device_appeared(port);
            }
            session.connect();
            cx.notify();
        });
        cx.notify();
    }

    /// Ends a session and takes it off the list, if its device is not there. What is remembered stays.
    pub fn close_session(&mut self, identity: &str, cx: &mut Context<Self>) {
        if self.selection.as_deref() == Some(identity) {
            self.selection = None;
        }
        if let Some(opened) = self.sessions.remove(identity) {
            // Usually a matter of milliseconds.
            opened.session.update(cx, |session, _| session.shut_down(Duration::from_millis(500)));
        }
        self.follow_sleep(cx);
        cx.notify();
    }

    /// Ends a session and forgets the device's name and settings.
    pub fn forget(&mut self, identity: &str, cx: &mut Context<Self>) {
        self.close_session(identity, cx);
        self.store.forget_device(identity);
        cx.notify();
    }

    /// Finishes every log and frees every port, and saves what is still to be saved. For when the app ends.
    pub fn shut_down(&mut self, cx: &mut App) {
        let end = Instant::now() + Duration::from_secs(3);
        for opened in self.sessions.values() {
            opened.session.update(cx, |session, _| session.shut_down(end.saturating_duration_since(Instant::now())));
        }
        self.sessions.clear();
        if let Err(error) = self.store.flush() {
            log::error!("Settings were not saved: {error}");
        }
    }

    /// Whether a file is being transferred in any session.
    pub fn is_transferring(&self, cx: &App) -> bool {
        self.sessions
            .values()
            .any(|opened| opened.session.read(cx).transfer().is_some_and(baudfox_session::Transfer::is_running))
    }

    /// The protocols that files were last sent and received with.
    pub fn last_protocols(&self) -> (TransferProtocol, TransferProtocol) {
        self.protocols
    }

    pub fn remember_protocol(&mut self, direction: Direction, protocol: TransferProtocol) {
        if direction == Direction::Sent {
            self.protocols.0 = protocol;
        } else {
            self.protocols.1 = protocol;
        }
    }

    // MARK: Panes

    pub fn panes(&self) -> Panes {
        self.selection
            .as_ref()
            .and_then(|selection| self.sessions.get(selection))
            .map(|opened| opened.panes)
            .unwrap_or_default()
    }

    pub fn change_panes(&mut self, change: impl FnOnce(&mut Panes), cx: &mut Context<Self>) {
        if let Some(opened) = self.selection.as_ref().and_then(|selection| self.sessions.get_mut(selection)) {
            change(&mut opened.panes);
            cx.notify();
        }
    }

    // MARK: What is remembered

    pub fn store(&self) -> &Arc<SettingsStore> {
        &self.store
    }

    pub fn ports(&self) -> &[Port] {
        &self.ports
    }

    pub fn friendly_name(&self, identity: &str) -> Option<String> {
        self.store.device(identity).and_then(|device| device.friendly_name)
    }

    /// An empty name gives the port its own back.
    pub fn rename(&mut self, identity: &str, name: &str, cx: &mut Context<Self>) {
        let name = name.trim().to_owned();
        self.store.update_device(identity, |device| device.friendly_name = (!name.is_empty()).then_some(name));
        cx.notify();
    }

    pub fn connects_automatically(&self, identity: &str) -> bool {
        self.store.device(identity).is_some_and(|device| device.auto_connect)
    }

    pub fn set_connects_automatically(&mut self, identity: &str, on: bool, cx: &mut Context<Self>) {
        if self.connects_automatically(identity) != on {
            self.store.update_device(identity, |device| device.auto_connect = on);
            cx.notify();
        }
    }

    /// Connecting by itself is for devices that are plugged in. Others are offered it only to turn it off again.
    pub fn offers_connecting_automatically(&self, port: &Port) -> bool {
        port.usb().is_some() || self.connects_automatically(&port.identity())
    }

    pub fn preferences(&self) -> &Preferences {
        &self.preferences
    }

    pub fn update_preferences(&mut self, change: impl FnOnce(&mut Preferences), cx: &mut Context<Self>) {
        self.store.update_preferences(change);
        let before = std::mem::replace(&mut self.preferences, self.store.preferences());
        if before.appearance != self.preferences.appearance {
            theme::set_appearance(self.preferences.appearance, cx);
        }
        for opened in self.sessions.values() {
            opened.session.update(cx, |session, cx| {
                session.preferences_changed(&self.preferences);
                cx.notify();
            });
        }
        self.follow_sleep(cx);
        cx.notify();
    }

    /// The colours changed, so a device that asks for the terminal's is to be told the new ones.
    pub fn colors_changed(&mut self, cx: &mut Context<Self>) {
        let palette = theme::terminal_palette(cx);
        for opened in self.sessions.values() {
            opened.session.update(cx, |session, cx| {
                session.set_palette(palette);
                cx.notify();
            });
        }
    }

    pub fn layout(&self) -> Layout {
        self.store.layout()
    }

    pub fn update_layout(&self, change: impl FnOnce(&mut Layout)) {
        self.store.update_layout(change);
    }

    fn follow_sleep(&mut self, cx: &App) {
        let connected = |opened: &Opened| matches!(opened.session.read(cx).state(), State::Open | State::Connecting);
        let wanted = self.preferences.prevent_sleep && self.sessions.values().any(connected);
        if wanted != self.wants_awake {
            self.wants_awake = wanted;
            self.awake = if wanted { Awake::hold() } else { None };
        }
    }

    /// Where the log of the selected session is, or else the folder that logs go to.
    pub fn show_log(&self, cx: &App) {
        let file = self.selected_session().and_then(|session| session.read(cx).log_file().map(Path::to_owned));
        if let Some(file) = file {
            cx.reveal_path(&file);
        } else {
            let folder = self.preferences.log_folder_or_default();
            if let Err(error) = std::fs::create_dir_all(&folder) {
                log::warn!("{} could not be created: {error}", folder.display());
            }
            cx.open_with_system(&folder);
        }
    }
}

/// Connects a session and lets everyone know.
pub fn connect(session: &Entity<Session>, cx: &mut App) {
    session.update(cx, |session, cx| {
        session.connect();
        cx.notify();
    });
}
