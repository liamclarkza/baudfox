//! Every command, with its place in the menus and its shortcut, in one table: [`MENUS`].
//!
//! A command is a gpui action. Whoever can carry it out handles it with `.on_action(..)`, wherever it came from: a
//! menu, a shortcut or a button. On macOS a menu item whose action nobody handles is greyed out by itself; on Windows
//! and Linux it follows [`MenuState`] alone.
//!
//! # Shortcuts
//!
//! A terminal has to be able to send any Ctrl+letter to the device, and any plain key. On macOS every shortcut
//! therefore has ⌘ in it. Windows and Linux have no such spare key, so there the shortcuts follow what terminals do:
//! Ctrl+Shift+letter, with the letter that GNOME Terminal, Konsole or Windows Terminal gives the same command.
//!
//! | Command | macOS | Windows, Linux | Why that one |
//! |---|---|---|---|
//! | Settings | ⌘, | Ctrl+, | Windows Terminal. Not a control character. |
//! | Quit | ⌘Q | Ctrl+Shift+Q | GNOME Terminal |
//! | Close Window | ⌘W | Ctrl+Shift+W | all three |
//! | Open Device Path | ⇧⌘O | Ctrl+Shift+O | |
//! | Bluetooth LE Devices | ⌥⌘B | Ctrl+Shift+P | Peripherals; B is break |
//! | Send Files | ⌘U | Ctrl+Shift+Y | U is taken on Linux, where Ctrl+Shift+U starts typing a Unicode code |
//! | Receive Files | ⇧⌘U | Ctrl+Shift+Z | as in ZMODEM |
//! | Copy, Paste | ⌘C, ⌘V | Ctrl+Shift+C, V; Ctrl+Insert, Shift+Insert | all three |
//! | Select All | ⌘A | Ctrl+Shift+A | Windows Terminal |
//! | Find | ⌘F | Ctrl+Shift+F | all three |
//! | Find Next, Previous | ⌘G, ⇧⌘G | Ctrl+Shift+G, H | GNOME Terminal |
//! | Use Selection for Find | ⌘E | Ctrl+Shift+J | Ctrl+Shift+E opens the emoji picker of older IBus |
//! | Show or Hide Sidebar | ⌃⌘S | Ctrl+Shift+M | |
//! | Rescan Serial Ports | ⌘R | Ctrl+F5 | F5 alone belongs to the device |
//! | Select Next, Previous Port | ⌘], ⌘[ | Ctrl+PageDown, Ctrl+PageUp | tabs in GNOME Terminal |
//! | Full Screen | ⌃⌘F | Ctrl+Shift+F11 | Konsole. F11 alone is a boot menu key |
//! | Connect or Disconnect | ⇧⌘K | Ctrl+Shift+N | New connection |
//! | Send Break | ⌘B | Ctrl+Shift+B | |
//! | Send Long Break | ⇧⌘B | Ctrl+Alt+Shift+B | it resets some devices, so it is hard to press by accident |
//! | Set or Clear DTR, RTS | ⇧⌘D, ⇧⌘R | Ctrl+Shift+D, R | |
//! | Session Settings | ⌘I | Ctrl+Shift+I | |
//! | Show or Hide Send Bar | ⇧⌘S | Ctrl+Shift+S | |
//! | Show or Hide Hex View | ⇧⌘H | Ctrl+Shift+X | H is Find Previous |
//! | Clear Screen | ⌘K | Ctrl+Shift+K | Windows Terminal, Konsole |
//! | Clear Scrollback | ⌥⌘K | Ctrl+Shift+Delete | |
//! | Start or Stop Log | ⇧⌘L | Ctrl+Shift+L | |
//! | Send, in the send bar | ⌘Return | Ctrl+Enter | only while the send bar has the keyboard |
//!
//! Ctrl+Alt+letter alone is avoided because Windows takes it for AltGr, which types letters on many keyboards, and
//! Alt+letter because it is how a terminal sends Meta. Ctrl+F1 to F4 and F7 to F10 belong to KDE.
//!
//! The keys for macOS are those of a US keyboard. With others macOS moves some of them to where they can be typed, and so
//! does [`init`].

use std::ops::Range;

use baudfox_core::settings::{Choice as _, TimestampMode};
use gpui_kit::component::GlobalState;
use gpui_kit::component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};
use gpui_kit::{Action, App, Global, KeyBinding, Menu, MenuItem, NoAction, OsAction, SystemMenuType, actions};

use crate::theme::Appearance;

actions!(
    baudfox,
    [
        About,
        OpenSettings,
        HideApp,
        HideOthers,
        ShowAll,
        Quit,
        CloseWindow,
        OpenDevicePath,
        BluetoothDevices,
        SendFile,
        ReceiveFile,
        Find,
        FindNext,
        FindPrevious,
        UseSelectionForFind,
        ToggleSidebar,
        RescanPorts,
        SelectNextPort,
        SelectPreviousPort,
        ToggleFullScreen,
        MinimizeWindow,
        ZoomWindow,
        /// Connects, or ends whatever connection or attempt there is.
        ToggleConnection,
        SendBreak,
        /// 3.5 seconds, with DTR low.
        SendLongBreak,
        ToggleDtr,
        PulseDtr,
        ToggleRts,
        PulseRts,
        OpenSessionSettings,
        ToggleSendBar,
        ToggleHexView,
        ResetElapsedTimer,
        ClearScreen,
        ClearScrollback,
        ResetTerminal,
        ResetByteCounters,
        ToggleLog,
        TogglePauseLog,
        ShowLog,
        /// Sends what the send bar holds. Only inside [`SEND_BAR_CONTEXT`].
        SubmitSendBar,
    ]
);

/// Chooses how lines are stamped in the terminal.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = baudfox, no_json)]
pub struct SetTimestamps(pub TimestampMode);

/// Chooses the app's appearance. The app handles this itself.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = baudfox, no_json)]
pub struct SetAppearance(pub Appearance);

/// The key context of the terminal. The element that takes the terminal's keystrokes must set it with `.key_context`:
/// it gives back to the device the keys that the window would use itself, which are Tab, Shift+Tab and, on Windows and
/// Linux, Ctrl+C.
pub const TERMINAL_CONTEXT: &str = "Terminal";

/// The key context of the send bar.
pub const SEND_BAR_CONTEXT: &str = "SendBar";

/// The key context of a sheet's row of buttons, set by `widgets::SheetFooter`. Enter in a sheet is its main button, but
/// on Windows and Linux one that has the keyboard, such as Cancel, expects Enter for itself.
pub const SHEET_FOOTER_CONTEXT: &str = "SheetFooter";

// MARK: What the menus depend on

/// What the menus show. Keep it current with [`update_menus`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MenuState {
    pub sidebar_hidden: bool,
    /// Whether the sidebar has a port to select.
    pub has_ports: bool,
    pub appearance: Appearance,
    /// The selected session, if there is one.
    pub session: Option<SessionMenu>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionMenu {
    pub connection: Connection,
    /// Whether DTR, RTS and break mean anything: not over Bluetooth LE.
    pub line_control: bool,
    pub dtr: bool,
    pub rts: bool,
    pub send_bar: bool,
    pub hex_view: bool,
    pub timestamps: TimestampMode,
    pub log: LogState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Connection {
    #[default]
    Closed,
    /// Connecting, or waiting for the device to return.
    Pending,
    Open,
}

impl Connection {
    /// What [`ToggleConnection`] does now, for menus and buttons.
    pub fn action_title(self) -> &'static str {
        match self {
            Self::Closed => "Connect",
            Self::Pending => "Stop",
            Self::Open => "Disconnect",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LogState {
    #[default]
    Off,
    On,
    Paused,
}

impl MenuState {
    fn session(&self, is: impl Fn(&SessionMenu) -> bool) -> bool {
        self.session.as_ref().is_some_and(is)
    }

    fn open(&self) -> bool {
        self.session(|session| session.connection == Connection::Open)
    }

    fn line_control(&self) -> bool {
        self.open() && self.session(|session| session.line_control)
    }
}

// MARK: The table

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Mac,
    Windows,
    Linux,
}

impl Os {
    pub const CURRENT: Self = if cfg!(target_os = "macos") {
        Self::Mac
    } else if cfg!(target_os = "windows") {
        Self::Windows
    } else {
        Self::Linux
    };
}

/// Where a line of the table applies.
#[derive(Clone, Copy, PartialEq)]
enum On {
    Every,
    Mac,
    NotMac,
}

impl On {
    fn covers(self, os: Os) -> bool {
        match self {
            Self::Every => true,
            Self::Mac => os == Os::Mac,
            Self::NotMac => os != Os::Mac,
        }
    }
}

enum Line {
    Item(Item),
    Rule(On),
    Menu(&'static str, fn(&MenuState) -> bool, &'static [Line]),
    Services,
    Appearances,
    Timestamps,
}

struct Item {
    on: On,
    title: fn(Os, &MenuState) -> &'static str,
    action: fn() -> Box<dyn Action>,
    /// The first is the one shown in the menu.
    mac: &'static [&'static str],
    other: &'static [&'static str],
    enabled: fn(&MenuState) -> bool,
    native: Option<OsAction>,
}

impl Item {
    const fn on(mut self, on: On) -> Self {
        self.on = on;
        self
    }

    const fn keys(mut self, mac: &'static [&'static str], other: &'static [&'static str]) -> Self {
        self.mac = mac;
        self.other = other;
        self
    }

    const fn when(mut self, enabled: fn(&MenuState) -> bool) -> Self {
        self.enabled = enabled;
        self
    }

    const fn native(mut self, action: OsAction) -> Self {
        self.native = Some(action);
        self
    }

    const fn line(self) -> Line {
        Line::Item(self)
    }

    fn shortcuts(&self, os: Os) -> &'static [&'static str] {
        if os == Os::Mac { self.mac } else { self.other }
    }
}

const fn item<A: Action + Default>(title: fn(Os, &MenuState) -> &'static str) -> Item {
    Item {
        on: On::Every,
        title,
        action: || Box::new(A::default()),
        mac: &[],
        other: &[],
        enabled: |_| true,
        native: None,
    }
}

const RULE: Line = Line::Rule(On::Every);

/// The menus, in order. On Windows and Linux, what macOS keeps in the app's own menu is under File and Help.
static MENUS: &[(On, &str, &[Line])] = &[
    (
        On::Mac,
        "Baudfox",
        &[
            item::<About>(|_, _| "About Baudfox").line(),
            RULE,
            item::<OpenSettings>(|_, _| "Settings…").keys(&["cmd-,"], &[]).line(),
            RULE,
            Line::Services,
            RULE,
            item::<HideApp>(|_, _| "Hide Baudfox").keys(&["cmd-h"], &[]).line(),
            item::<HideOthers>(|_, _| "Hide Others").keys(&["alt-cmd-h"], &[]).line(),
            item::<ShowAll>(|_, _| "Show All").line(),
            RULE,
            item::<Quit>(|_, _| "Quit Baudfox").keys(&["cmd-q"], &[]).line(),
        ],
    ),
    (
        On::Every,
        "File",
        &[
            item::<OpenDevicePath>(|_, _| "Open Device Path…").keys(&["shift-cmd-o"], &["ctrl-shift-o"]).line(),
            item::<BluetoothDevices>(|_, _| "Bluetooth LE Devices…").keys(&["alt-cmd-b"], &["ctrl-shift-p"]).line(),
            RULE,
            item::<SendFile>(|_, _| "Send Files…").keys(&["cmd-u"], &["ctrl-shift-y"]).when(MenuState::open).line(),
            item::<ReceiveFile>(|_, _| "Receive Files…")
                .keys(&["shift-cmd-u"], &["ctrl-shift-z"])
                .when(MenuState::open)
                .line(),
            Line::Rule(On::NotMac),
            item::<OpenSettings>(|_, _| "Settings…").on(On::NotMac).keys(&[], &["ctrl-,"]).line(),
            RULE,
            item::<CloseWindow>(|_, _| "Close Window").keys(&["cmd-w"], &["ctrl-shift-w"]).line(),
            item::<Quit>(|os, _| if os == Os::Windows { "Exit" } else { "Quit" })
                .on(On::NotMac)
                .keys(&[], &["ctrl-shift-q"])
                .line(),
        ],
    ),
    (
        On::Every,
        "Edit",
        &[
            item::<Undo>(|_, _| "Undo").on(On::Mac).native(OsAction::Undo).line(),
            item::<Redo>(|_, _| "Redo").on(On::Mac).native(OsAction::Redo).line(),
            Line::Rule(On::Mac),
            item::<Cut>(|_, _| "Cut").on(On::Mac).native(OsAction::Cut).line(),
            item::<Copy>(|_, _| "Copy")
                .keys(&["cmd-c"], &["ctrl-shift-c", "ctrl-insert"])
                .native(OsAction::Copy)
                .line(),
            item::<Paste>(|_, _| "Paste")
                .keys(&["cmd-v"], &["ctrl-shift-v", "shift-insert"])
                .native(OsAction::Paste)
                .line(),
            item::<SelectAll>(|_, _| "Select All")
                .keys(&["cmd-a"], &["ctrl-shift-a"])
                .native(OsAction::SelectAll)
                .line(),
            RULE,
            Line::Menu(
                "Find",
                |state| state.session.is_some(),
                &[
                    item::<Find>(|_, _| "Find…").keys(&["cmd-f"], &["ctrl-shift-f"]).line(),
                    item::<FindNext>(|_, _| "Find Next").keys(&["cmd-g"], &["ctrl-shift-g"]).line(),
                    item::<FindPrevious>(|_, _| "Find Previous").keys(&["shift-cmd-g"], &["ctrl-shift-h"]).line(),
                    item::<UseSelectionForFind>(|_, _| "Use Selection for Find")
                        .keys(&["cmd-e"], &["ctrl-shift-j"])
                        .line(),
                ],
            ),
        ],
    ),
    (
        On::Every,
        "View",
        &[
            item::<ToggleSidebar>(|_, state| if state.sidebar_hidden { "Show Sidebar" } else { "Hide Sidebar" })
                .keys(&["ctrl-cmd-s"], &["ctrl-shift-m"])
                .line(),
            item::<RescanPorts>(|_, _| "Rescan Serial Ports").keys(&["cmd-r"], &["ctrl-f5"]).line(),
            item::<SelectNextPort>(|_, _| "Select Next Port")
                .keys(&["cmd-]"], &["ctrl-pagedown"])
                .when(|state| state.has_ports)
                .line(),
            item::<SelectPreviousPort>(|_, _| "Select Previous Port")
                .keys(&["cmd-["], &["ctrl-pageup"])
                .when(|state| state.has_ports)
                .line(),
            RULE,
            Line::Menu("Appearance", |_| true, &[Line::Appearances]),
            RULE,
            item::<ToggleFullScreen>(|_, _| "Full Screen").keys(&["ctrl-cmd-f"], &["ctrl-shift-f11"]).line(),
        ],
    ),
    (
        On::Every,
        "Connection",
        &[
            item::<ToggleConnection>(|_, state| {
                state.session.as_ref().map_or(Connection::Closed, |session| session.connection).action_title()
            })
            .keys(&["shift-cmd-k"], &["ctrl-shift-n"])
            .when(|state| state.session.is_some())
            .line(),
            RULE,
            item::<SendBreak>(|_, _| "Send Break")
                .keys(&["cmd-b"], &["ctrl-shift-b"])
                .when(MenuState::line_control)
                .line(),
            item::<SendLongBreak>(|_, _| "Send Long Break")
                .keys(&["shift-cmd-b"], &["ctrl-alt-shift-b"])
                .when(MenuState::line_control)
                .line(),
            RULE,
            // Not ⌥⌘D or ⌃⌘D: macOS takes those for hiding the Dock and for Look Up before the app sees them.
            item::<ToggleDtr>(|_, state| if state.session(|session| session.dtr) { "Clear DTR" } else { "Set DTR" })
                .keys(&["shift-cmd-d"], &["ctrl-shift-d"])
                .when(MenuState::line_control)
                .line(),
            item::<PulseDtr>(|_, _| "Pulse DTR").when(MenuState::line_control).line(),
            item::<ToggleRts>(|_, state| if state.session(|session| session.rts) { "Clear RTS" } else { "Set RTS" })
                .keys(&["shift-cmd-r"], &["ctrl-shift-r"])
                .when(MenuState::line_control)
                .line(),
            item::<PulseRts>(|_, _| "Pulse RTS").when(MenuState::line_control).line(),
        ],
    ),
    (
        On::Every,
        "Terminal",
        &[
            item::<OpenSessionSettings>(|_, _| "Session Settings…")
                .keys(&["cmd-i"], &["ctrl-shift-i"])
                .when(|state| state.session.is_some())
                .line(),
            item::<ToggleSendBar>(|_, state| {
                if state.session(|session| session.send_bar) { "Hide Send Bar" } else { "Show Send Bar" }
            })
            .keys(&["shift-cmd-s"], &["ctrl-shift-s"])
            .when(|state| state.session.is_some())
            .line(),
            item::<ToggleHexView>(|_, state| {
                if state.session(|session| session.hex_view) { "Hide Hex View" } else { "Show Hex View" }
            })
            .keys(&["shift-cmd-h"], &["ctrl-shift-x"])
            .when(|state| state.session.is_some())
            .line(),
            Line::Menu(
                "Timestamps",
                |state| state.session.is_some(),
                &[Line::Timestamps, RULE, item::<ResetElapsedTimer>(|_, _| "Reset Elapsed Timer").line()],
            ),
            RULE,
            item::<ClearScreen>(|_, _| "Clear Screen")
                .keys(&["cmd-k"], &["ctrl-shift-k"])
                .when(|state| state.session.is_some())
                .line(),
            item::<ClearScrollback>(|_, _| "Clear Scrollback")
                .keys(&["alt-cmd-k"], &["ctrl-shift-delete"])
                .when(|state| state.session.is_some())
                .line(),
            item::<ResetTerminal>(|_, _| "Reset Terminal").when(|state| state.session.is_some()).line(),
            item::<ResetByteCounters>(|_, _| "Reset Byte Counters").when(|state| state.session.is_some()).line(),
            RULE,
            item::<ToggleLog>(|_, state| {
                if state.session(|session| session.log != LogState::Off) { "Stop Log" } else { "Start Log" }
            })
            .keys(&["shift-cmd-l"], &["ctrl-shift-l"])
            .when(|state| state.session.is_some())
            .line(),
            item::<TogglePauseLog>(|_, state| {
                if state.session(|session| session.log == LogState::Paused) { "Resume Log" } else { "Pause Log" }
            })
            .when(|state| state.session(|session| session.log != LogState::Off))
            .line(),
            item::<ShowLog>(|os, _| match os {
                Os::Mac => "Show Log in Finder",
                Os::Windows => "Show Log in File Explorer",
                Os::Linux => "Show Log in Files",
            })
            .when(|state| state.session.is_some())
            .line(),
        ],
    ),
    (
        On::Mac,
        "Window",
        &[
            item::<MinimizeWindow>(|_, _| "Minimize").keys(&["cmd-m"], &[]).line(),
            item::<ZoomWindow>(|_, _| "Zoom").line(),
        ],
    ),
    (On::NotMac, "Help", &[item::<About>(|_, _| "About Baudfox").line()]),
];

// MARK: Menus

/// The menus for `os` in `state`.
pub fn menus(os: Os, state: &MenuState) -> Vec<Menu> {
    let shown = MENUS.iter().filter(|(on, ..)| on.covers(os));
    shown.map(|(_, name, lines)| Menu::new(*name).items(menu_items(lines, os, state))).collect()
}

fn menu_items(lines: &[Line], os: Os, state: &MenuState) -> Vec<MenuItem> {
    let mut items = Vec::new();
    for line in lines {
        match line {
            Line::Item(item) if item.on.covers(os) => items.push(
                MenuItem::Action {
                    name: (item.title)(os, state).into(),
                    action: (item.action)(),
                    os_action: item.native,
                    checked: false,
                    disabled: false,
                }
                .disabled(!(item.enabled)(state)),
            ),
            Line::Rule(on) if on.covers(os) => items.push(MenuItem::separator()),
            Line::Item(_) | Line::Rule(_) => {}
            Line::Menu(name, enabled, lines) => {
                let enabled = enabled(state);
                // The menu bar in the window opens a disabled menu all the same, so what is in it is disabled too.
                let inside = menu_items(lines, os, state).into_iter().map(|item| match enabled {
                    true => item,
                    false => item.disabled(true),
                });
                items.push(MenuItem::submenu(Menu::new(*name).items(inside).disabled(!enabled)));
            }
            Line::Services => items.push(MenuItem::os_submenu("Services", SystemMenuType::Services)),
            Line::Appearances => items.extend(Appearance::ALL.iter().map(|&choice| {
                // "System" alone would not say what it follows.
                let name = if choice == Appearance::System { "Match System" } else { choice.label() };
                MenuItem::action(name, SetAppearance(choice)).checked(state.appearance == choice)
            })),
            Line::Timestamps => items.extend(TimestampMode::ALL.iter().map(|&mode| {
                MenuItem::action(mode.label(), SetTimestamps(mode))
                    .checked(state.session(|session| session.timestamps == mode))
            })),
        }
    }
    items
}

/// The state the menus were last built for. Observe this global to follow them.
pub struct CurrentMenus(MenuState);

impl Global for CurrentMenus {}

/// The state the menus show now.
pub fn menu_state(cx: &App) -> MenuState {
    cx.try_global::<CurrentMenus>().map(|current| current.0.clone()).unwrap_or_default()
}

/// Changes what the menus show: titles, what is ticked and what is greyed out. Costs nothing when nothing changed, so
/// it can be called whenever something might have. A menu that is open on Windows or Linux closes if it did.
pub fn update_menus(cx: &mut App, change: impl FnOnce(&mut MenuState)) {
    let before = cx.try_global::<CurrentMenus>().map(|current| current.0.clone());
    let mut state = before.clone().unwrap_or_default();
    change(&mut state);
    if before.as_ref() == Some(&state) {
        return;
    }
    show_menus(&state, cx);
    cx.set_global(CurrentMenus(state));
}

fn show_menus(state: &MenuState, cx: &mut App) {
    cx.set_menus(menus(Os::CURRENT, state));
    // The menu bar in the window, which is also drawn on macOS in tests and screenshots.
    let drawn = if Os::CURRENT == Os::Mac { Os::Linux } else { Os::CURRENT };
    GlobalState::global_mut(cx).set_app_menus(menus(drawn, state).into_iter().map(Menu::owned).collect());
}

// MARK: Shortcuts

/// The shortcuts that hold in one place only, as context, action and keys on macOS and elsewhere.
#[expect(clippy::type_complexity, reason = "read once, right below")]
static LOCAL_KEYS: &[(&str, fn() -> Box<dyn Action>, &[&str], &[&str])] = &[
    (SEND_BAR_CONTEXT, || Box::new(SubmitSendBar), &["cmd-enter"], &["ctrl-enter"]),
    (TERMINAL_CONTEXT, || Box::new(NoAction), &["tab", "shift-tab"], &["tab", "shift-tab", "ctrl-c"]),
    // The window has ⌘C for text selected outside the terminal, and would come first.
    (TERMINAL_CONTEXT, || Box::new(Copy), &["cmd-c"], &[]),
    (SHEET_FOOTER_CONTEXT, || Box::new(NoAction), &[], &["enter"]),
];

/// Every command's shortcuts on `os`: keys, action, and the key context they are limited to.
fn shortcuts(os: Os) -> Vec<(&'static str, Box<dyn Action>, Option<&'static str>)> {
    fn collect(lines: &'static [Line], os: Os, found: &mut Vec<(&'static str, Box<dyn Action>, Option<&'static str>)>) {
        for line in lines {
            match line {
                Line::Item(item) if item.on.covers(os) => {
                    found.extend(item.shortcuts(os).iter().map(|keys| (*keys, (item.action)(), None)));
                }
                Line::Menu(_, _, lines) => collect(lines, os, found),
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    for (_, _, lines) in MENUS.iter().filter(|(on, ..)| on.covers(os)) {
        collect(lines, os, &mut found);
    }
    for (context, action, mac, other) in LOCAL_KEYS {
        let keys = if os == Os::Mac { mac } else { other };
        found.extend(keys.iter().map(|keys| (*keys, action(), Some(*context))));
    }
    found
}

/// Where our shortcuts are among all that are bound.
struct OurBindings(Range<usize>);

impl Global for OurBindings {}

/// Binds the shortcuts and builds the menus. Call once, after `gpui_kit::init`.
///
/// On macOS the shortcuts follow the keyboard layout, as those of other apps do: with a German keyboard, where typing a
/// bracket takes Option, ⌘[ and ⌘] become ⌘Ö and ⌘Ä.
pub fn init(cx: &mut App) {
    bind(cx);
    update_menus(cx, |_| {});
    if Os::CURRENT == Os::Mac {
        cx.on_keyboard_layout_change(|cx| {
            bind(cx);
            // The system's menus show the keys that were bound when they were built.
            show_menus(&menu_state(cx), cx);
        })
        .detach();
    }
}

/// Binds the shortcuts for the present keyboard layout, in place of those bound before.
fn bind(cx: &mut App) {
    let ours: Vec<KeyBinding> = shortcuts(Os::CURRENT)
        .into_iter()
        .filter_map(|(keys, action, context)| {
            let context = context.and_then(|context| gpui_kit::KeyBindingContextPredicate::parse(context).ok());
            KeyBinding::load(keys, action, context.map(Into::into), Os::CURRENT == Os::Mac, None, cx)
                .inspect_err(|error| log::error!("Shortcut {keys}: {error}"))
                .ok()
        })
        .collect();
    // gpui can only add shortcuts or drop all of them. Of two for the same keys the later one wins, so every other has
    // to keep its place.
    let mut all: Vec<KeyBinding> = cx.key_bindings().borrow().bindings().cloned().collect();
    let before = cx.try_global::<OurBindings>().map_or(all.len()..all.len(), |before| before.0.clone());
    let now = before.start..before.start + ours.len();
    all.splice(before, ours);
    cx.clear_key_bindings();
    cx.bind_keys(all);
    cx.set_global(OurBindings(now));
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui_kit::Keystroke;

    use super::*;

    const ALL: [Os; 3] = [Os::Mac, Os::Windows, Os::Linux];

    fn keystroke(keys: &'static str) -> Keystroke {
        Keystroke::parse(keys).unwrap_or_else(|error| panic!("{keys}: {error}"))
    }

    #[test]
    fn no_shortcut_takes_a_key_the_device_may_need() {
        for os in ALL {
            for (keys, action, context) in shortcuts(os) {
                if context.is_some() {
                    continue;
                }
                let Keystroke { modifiers, key, .. } = keystroke(keys);
                if os == Os::Mac {
                    assert!(modifiers.platform, "{keys} ({}) has no Command key", action.name());
                    continue;
                }
                assert!(modifiers.control || (modifiers.shift && key == "insert"), "{keys} is a key to type with");
                // Ctrl with these is a control character, 0x00 to 0x1F.
                let control_character =
                    key.len() == 1 && key.chars().all(|c| c.is_alphabetic() || "@[\\]^_?".contains(c));
                assert!(!control_character || modifiers.shift, "{keys} is a control character");
                assert!(!modifiers.alt || modifiers.shift, "{keys} is AltGr on Windows");
            }
        }
    }

    #[test]
    fn no_two_commands_share_a_shortcut() {
        for os in ALL {
            let mut seen = HashSet::new();
            for (keys, _, context) in shortcuts(os) {
                assert!(seen.insert((keystroke(keys), context)), "{keys} twice on {os:?}");
            }
        }
    }

    #[test]
    fn shortcuts_the_system_takes_first_are_left_alone() {
        let mac = ["shift-cmd-q", "ctrl-cmd-q", "alt-cmd-d", "ctrl-cmd-d", "shift-cmd-3", "shift-cmd-4", "shift-cmd-5"];
        let windows = ["ctrl-shift-escape", "ctrl-escape", "ctrl-shift-0", "alt-f4", "ctrl-alt-delete"];
        let linux = ["ctrl-shift-u", "ctrl-shift-e", "ctrl-alt-t", "ctrl-alt-l", "ctrl-f1", "ctrl-f2", "ctrl-f9"];
        for (os, reserved) in [(Os::Mac, &mac[..]), (Os::Windows, &windows), (Os::Linux, &linux)] {
            let reserved: Vec<Keystroke> = reserved.iter().map(|keys| keystroke(keys)).collect();
            for (keys, ..) in shortcuts(os) {
                assert!(!reserved.contains(&keystroke(keys)), "{keys} belongs to {os:?}");
            }
        }
    }

    #[gpui_kit::test]
    fn binding_again_for_another_keyboard_replaces_only_our_own(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            init(cx);
            cx.bind_keys([KeyBinding::new("f5", ClearScreen, None)]);
            let bound = |cx: &App| -> Vec<String> {
                let all = cx.key_bindings();
                let all = all.borrow();
                all.bindings().map(|one| format!("{:?} {}", one.keystrokes(), one.action().name())).collect()
            };
            let before = bound(cx);
            assert!(before.last().is_some_and(|last| last.contains("ClearScreen")));
            bind(cx);
            bind(cx);
            assert_eq!(bound(cx), before);
        });
    }

    /// Every item under `menus`, as "Menu › Title", with whether it can be chosen and whether it is ticked.
    fn listing(menus: Vec<Menu>) -> Vec<(String, bool, bool)> {
        fn walk(prefix: &str, items: Vec<MenuItem>, enabled: bool, found: &mut Vec<(String, bool, bool)>) {
            for item in items {
                let (can, ticked) = (enabled && !item.is_disabled(), item.is_checked());
                match item {
                    MenuItem::Action { name, .. } => found.push((format!("{prefix} › {name}"), can, ticked)),
                    MenuItem::Submenu(menu) => walk(&format!("{prefix} › {}", menu.name), menu.items, can, found),
                    _ => {}
                }
            }
        }
        let mut found = Vec::new();
        for menu in menus {
            walk(&menu.name, menu.items, true, &mut found);
        }
        found
    }

    fn find(listing: &[(String, bool, bool)], title: &str) -> (bool, bool) {
        let found = listing.iter().find(|(name, ..)| name == title).unwrap_or_else(|| panic!("no {title}"));
        (found.1, found.2)
    }

    #[test]
    fn every_system_offers_the_same_commands() {
        let names = |os| -> HashSet<&'static str> {
            let mut found = HashSet::new();
            fn walk(lines: &[Line], os: Os, found: &mut HashSet<&'static str>) {
                for line in lines {
                    match line {
                        Line::Item(item) if item.on.covers(os) => _ = found.insert((item.action)().name()),
                        Line::Menu(_, _, lines) => walk(lines, os, found),
                        _ => {}
                    }
                }
            }
            for (_, _, lines) in MENUS.iter().filter(|(on, ..)| on.covers(os)) {
                walk(lines, os, &mut found);
            }
            found
        };
        // What the system or the title bar does on Windows and Linux, or a field's own menu.
        let only_mac = ["HideApp", "HideOthers", "ShowAll", "MinimizeWindow", "ZoomWindow"];
        let missing: Vec<_> = names(Os::Mac).difference(&names(Os::Linux)).copied().collect();
        for name in missing {
            let short = name.rsplit("::").next().unwrap_or(name);
            assert!(only_mac.contains(&short) || ["Undo", "Redo", "Cut"].contains(&short), "{name} is on macOS only");
        }
        assert_eq!(names(Os::Windows), names(Os::Linux));
    }

    #[test]
    fn commands_for_the_session_need_a_session_and_line_commands_an_open_port() {
        let mut state = MenuState::default();
        let without = listing(menus(Os::Linux, &state));
        for title in
            ["Connection › Connect", "Terminal › Clear Screen", "Terminal › Timestamps › Off", "Edit › Find › Find…"]
        {
            assert!(!find(&without, title).0, "{title} without a session");
        }
        assert!(find(&without, "File › Open Device Path…").0);

        let session = SessionMenu { line_control: true, ..Default::default() };
        state.session = Some(session.clone());
        let closed = listing(menus(Os::Linux, &state));
        assert!(find(&closed, "Connection › Connect").0);
        assert!(!find(&closed, "Connection › Send Break").0);
        assert!(!find(&closed, "File › Send Files…").0);

        state.session = Some(SessionMenu { connection: Connection::Open, dtr: true, ..session.clone() });
        let open = listing(menus(Os::Linux, &state));
        for title in
            ["Connection › Disconnect", "Connection › Send Break", "Connection › Clear DTR", "Connection › Set RTS"]
        {
            assert!(find(&open, title).0, "{title} with an open port");
        }

        state.session = Some(SessionMenu { connection: Connection::Open, line_control: false, ..session });
        let bluetooth = listing(menus(Os::Linux, &state));
        assert!(!find(&bluetooth, "Connection › Send Break").0);
        assert!(find(&bluetooth, "File › Send Files…").0);
    }

    #[test]
    fn choices_are_ticked_and_titles_say_what_will_happen() {
        let state = MenuState {
            sidebar_hidden: true,
            appearance: Appearance::Dark,
            session: Some(SessionMenu {
                timestamps: TimestampMode::Delta,
                log: LogState::Paused,
                hex_view: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        for os in ALL {
            let items = listing(menus(os, &state));
            assert!(find(&items, "View › Appearance › Dark").1);
            assert!(!find(&items, "View › Appearance › Match System").1);
            assert!(find(&items, "Terminal › Timestamps › Delta (since previous line)").1);
            for title in
                ["View › Show Sidebar", "Terminal › Hide Hex View", "Terminal › Stop Log", "Terminal › Resume Log"]
            {
                assert!(find(&items, title).0, "{title}");
            }
        }
    }
}
