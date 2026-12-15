//! The main window: sidebar, top bar, session and status bar, and what the menus' commands do.

use std::collections::HashMap;
use std::ops::Range;
use std::path::PathBuf;

use baudfox_core::store::{self, Layout};
use baudfox_session::{Direction, Session, State};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::{Theme, WindowExt as _, h_flex, v_flex, window_paddings};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Render, Stateful, Styled as _, Subscription, Window, WindowBounds, bounds, div, point,
    px, size,
};
use uuid::Uuid;

use crate::actions::{self, *};
use crate::ble_sheet::BleSheet;
use crate::icons::Symbol;
use crate::session_settings::{SessionSettingsSheet, Tab};
use crate::session_view::{FilesDropped, SessionView};
use crate::settings_window;
use crate::sheets::{Question, ask, ask_for_text, tell};
use crate::sidebar::{Sidebar, SidebarEvent};
use crate::status_bar::StatusBar;
use crate::terminal_view::TerminalView;
use crate::theme::{self, PAGE, palette};
use crate::title_bar::{Chrome, MenuBar, WindowCorners, round_corners};
use crate::top_bar::{CustomBaudRate, TopBar};
use crate::transfer_sheet::TransferSheet;
use crate::widgets::{card, empty_note, open_sheet};
use crate::workspace::{Workspace, connect};

/// How the window was left, to be put back the next time.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    /// Where the window was. On macOS this is relative to `display`. `None` for a window of the usual size in the middle
    /// of the main display.
    pub bounds: Option<WindowBounds>,
    /// The display the window was on. The same display has the same identifier after a restart.
    pub display: Option<Uuid>,
    pub sidebar_width: Pixels,
    pub sidebar_hidden: bool,
}

impl Default for Placement {
    fn default() -> Self {
        Self { bounds: None, display: None, sidebar_width: px(264.), sidebar_hidden: false }
    }
}

impl Placement {
    /// From what the last run left.
    pub fn stored(layout: &Layout) -> Self {
        let window = layout.window;
        let bounds = window.map(|window| {
            let bounds = bounds(point(px(window.x), px(window.y)), size(px(window.width), px(window.height)));
            if window.maximized { WindowBounds::Maximized(bounds) } else { WindowBounds::Windowed(bounds) }
        });
        Self {
            bounds,
            display: window.and_then(|window| window.display),
            sidebar_width: px(layout.sidebar_width),
            sidebar_hidden: layout.sidebar_hidden,
        }
    }

    fn store(&self, layout: &mut Layout) {
        layout.sidebar_width = self.sidebar_width.into();
        layout.sidebar_hidden = self.sidebar_hidden;
        // A window in full screen has the bounds it goes back to. It does not start in full screen the next time.
        layout.window = self.bounds.map(|window| {
            let bounds = window.get_bounds();
            store::WindowBounds {
                x: bounds.origin.x.into(),
                y: bounds.origin.y.into(),
                width: bounds.size.width.into(),
                height: bounds.size.height.into(),
                maximized: matches!(window, WindowBounds::Maximized(_)),
                display: self.display,
            }
        });
    }
}

const SIDEBAR_WIDTHS: Range<Pixels> = px(200.)..px(420.);

/// What the top bar and the status bar need to show all their controls and the start of the device's name. A window of
/// the least width has this beside the narrowest sidebar, so the sum of the two may not exceed it.
const CONTENT_MIN_WIDTH: Pixels = px(660.);

/// How wide the sidebar may be drawn in a window as wide as this one.
fn sidebar_widths(window: &Window) -> Range<Pixels> {
    let frame = window_paddings(window);
    let room = window.viewport_size().width - frame.left - frame.right - CONTENT_MIN_WIDTH;
    SIDEBAR_WIDTHS.start..room.clamp(SIDEBAR_WIDTHS.start, SIDEBAR_WIDTHS.end)
}

pub struct MainWindow {
    chrome: Chrome,
    workspace: Entity<Workspace>,
    focus_handle: FocusHandle,
    menu_bar: Option<Entity<MenuBar>>,
    sidebar: Entity<Sidebar>,
    top_bar: Entity<TopBar>,
    /// One for each session that has been looked at, which keeps where it was scrolled to and what was typed.
    sessions: HashMap<String, (Entity<SessionView>, Subscription)>,
    /// The session that is shown.
    shown: Option<String>,
    status_bar: Entity<StatusBar>,
    panes: Entity<ResizableState>,
    sidebar_width: Pixels,
    sidebar_hidden: bool,
    _subscriptions: Vec<Subscription>,
}

impl MainWindow {
    pub fn new(
        workspace: Entity<Workspace>,
        placement: &Placement,
        chrome: Chrome,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let hidden = placement.sidebar_hidden;
        actions::update_menus(cx, |menus| menus.sidebar_hidden = hidden);
        let sidebar = cx.new(|cx| Sidebar::new(chrome, workspace.clone(), window, cx));
        let top_bar = cx.new(|cx| TopBar::new(chrome, workspace.clone(), cx));
        let subscriptions = vec![
            theme::follow_system(window, cx),
            // Commands go to what has the keyboard, and outwards from there. When that is taken off the screen the
            // window takes over, so that the menus and shortcuts keep working.
            cx.on_focus_lost(window, |this, window, cx| this.focus_session(window, cx)),
            cx.observe_in(&workspace, window, |this, _, window, cx| {
                // A sheet keeps the keyboard.
                if this.workspace_changed(window, cx) && !window.has_active_dialog(cx) {
                    this.focus_session(window, cx);
                }
            }),
            cx.observe_global::<Theme>(|this, cx| this.workspace.update(cx, Workspace::colors_changed)),
            cx.observe_window_bounds(window, |this, window, cx| this.remember_placement(window, cx)),
            cx.subscribe_in(&sidebar, window, Self::sidebar_asks),
            cx.subscribe_in(&top_bar, window, |this, _, _: &CustomBaudRate, window, cx| {
                this.ask_for_baud_rate(window, cx);
            }),
        ];
        let mut this = Self {
            chrome,
            focus_handle,
            menu_bar: (chrome == Chrome::Drawn).then(|| cx.new(MenuBar::new)),
            sidebar,
            top_bar,
            sessions: HashMap::new(),
            shown: None,
            status_bar: cx.new(|cx| StatusBar::new(workspace.clone(), cx)),
            panes: cx.new(|_| ResizableState::default()),
            sidebar_width: placement.sidebar_width.clamp(SIDEBAR_WIDTHS.start, SIDEBAR_WIDTHS.end),
            sidebar_hidden: hidden,
            workspace,
            _subscriptions: subscriptions,
        };
        if this.workspace_changed(window, cx) {
            this.focus_session(window, cx);
        }
        this
    }

    pub fn workspace(&self) -> &Entity<Workspace> {
        &self.workspace
    }

    /// The view of the selected session.
    pub fn session_view(&self) -> Option<&Entity<SessionView>> {
        self.sessions.get(self.shown.as_ref()?).map(|(view, _)| view)
    }

    fn focus_session(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.session_view() {
            Some(view) => view.update(cx, |view, cx| view.focus(window, cx)),
            None => self.focus_handle.focus(window, cx),
        }
    }

    /// Shows the selected session, lets go of those that are gone, and brings the menus up to date. Returns whether
    /// another session is shown than before.
    fn workspace_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let workspace = self.workspace.read(cx);
        self.sessions.retain(|identity, _| workspace.existing_session(identity).is_some());
        let selected = workspace.selection().map(str::to_owned);
        let session = workspace.selected_session().cloned();
        if let (Some(identity), Some(session)) = (&selected, session)
            && !self.sessions.contains_key(identity)
        {
            let view = cx.new(|cx| SessionView::new(self.workspace.clone(), session, window, cx));
            let follow = cx.subscribe_in(&view, window, |this, _, FilesDropped(paths), window, cx| {
                this.transfer(Direction::Sent, paths.clone(), window, cx);
            });
            self.sessions.insert(identity.clone(), (view, follow));
        }
        let switched = selected != self.shown;
        self.shown = selected;
        self.update_menus(cx);
        // Where the system lists windows.
        let name = self.session(cx).map(|session| session.read(cx).name());
        window.set_window_title(name.as_deref().unwrap_or("Baudfox"));
        cx.notify();
        switched
    }

    fn update_menus(&self, cx: &mut Context<Self>) {
        let workspace = self.workspace.read(cx);
        let panes = workspace.panes();
        let session = workspace.selected_session().map(|session| {
            let session = session.read(cx);
            SessionMenu {
                connection: match session.state() {
                    State::Open => Connection::Open,
                    State::Connecting | State::Waiting => Connection::Pending,
                    State::Closed | State::Failed(_) => Connection::Closed,
                },
                line_control: session.supports_line_control(),
                dtr: session.modem().dtr,
                rts: session.modem().rts,
                send_bar: panes.send_bar,
                hex_view: panes.hex,
                timestamps: session.settings().terminal.timestamps,
                log: match (session.log_file(), session.log_is_paused()) {
                    (None, _) => LogState::Off,
                    (Some(_), false) => LogState::On,
                    (Some(_), true) => LogState::Paused,
                },
            }
        });
        let (has_ports, appearance) = (workspace.has_ports(cx), workspace.preferences().appearance);
        actions::update_menus(cx, |menus| {
            (menus.has_ports, menus.appearance, menus.session) = (has_ports, appearance, session);
        });
    }

    fn remember_placement(&self, window: &Window, cx: &App) {
        let placement = self.placement(window, cx);
        self.workspace.read(cx).update_layout(|layout| placement.store(layout));
    }

    // MARK: Commands

    fn session(&self, cx: &App) -> Option<Entity<Session>> {
        self.workspace.read(cx).selected_session().cloned()
    }

    /// Does something to the selected session.
    fn with_session(&self, cx: &mut Context<Self>, act: impl FnOnce(&mut Session)) {
        if let Some(session) = self.session(cx) {
            session.update(cx, |session, cx| {
                act(session);
                cx.notify();
            });
        }
    }

    fn sidebar_asks(&mut self, _: &Entity<Sidebar>, event: &SidebarEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            SidebarEvent::Left => self.focus_session(window, cx),
            SidebarEvent::Rename(identity) => self.rename(identity.clone(), window, cx),
            SidebarEvent::Forget(identity) => self.forget(identity.clone(), window, cx),
        }
    }

    fn name_of(&self, identity: &str, cx: &mut Context<Self>) -> String {
        let session = self.workspace.update(cx, |workspace, cx| workspace.session(identity, cx));
        session.map(|session| session.read(cx).name()).unwrap_or_default()
    }

    pub fn rename(&mut self, identity: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_of(&identity, cx);
        let session = self.workspace.read(cx).existing_session(&identity);
        let own_name = session.map(|session| session.read(cx).auto_name().to_owned()).unwrap_or_default();
        let workspace = self.workspace.clone();
        let question = Question {
            title: "Rename Device".into(),
            placeholder: own_name.into(),
            text: name.into(),
            confirm: "Rename".into(),
            explanation: Some("Leave it empty to go back to the device's own name.".into()),
            may_be_empty: true,
            ..Question::default()
        };
        let rename = move |name: &str, _: &mut Window, cx: &mut App| {
            workspace.update(cx, |workspace, cx| workspace.rename(&identity, name, cx));
            Ok(())
        };
        ask_for_text(question, rename, window, cx);
    }

    pub fn forget(&mut self, identity: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_of(&identity, cx);
        let workspace = self.workspace.clone();
        ask(
            format!("Forget “{name}”?"),
            "This disconnects the device and removes its name and saved settings. It can't be undone.",
            "Forget",
            move |_, cx| workspace.update(cx, |workspace, cx| workspace.forget(&identity, cx)),
            window,
            cx,
        );
    }

    fn ask_for_baud_rate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let question = Question {
            title: "Custom Baud Rate".into(),
            placeholder: "e.g. 1000000".into(),
            text: session.read(cx).settings().line.baud_rate.to_string().into(),
            confirm: "Set".into(),
            mono: true,
            ..Question::default()
        };
        let set = move |text: &str, _: &mut Window, cx: &mut App| {
            let rate = text.parse().ok().filter(|rate| *rate > 0).ok_or("A baud rate is a whole number.")?;
            session.update(cx, |session, cx| {
                session.set_baud_rate(rate);
                cx.notify();
            });
            Ok(())
        };
        ask_for_text(question, set, window, cx);
    }

    fn open_device_path(&mut self, _: &OpenDevicePath, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        let example = match actions::Os::CURRENT {
            actions::Os::Mac => "/dev/ttys004",
            actions::Os::Linux => "/dev/pts/4",
            actions::Os::Windows => "COM12",
        };
        let question = Question {
            title: "Open Device Path".into(),
            explanation: Some(
                "For serial devices that aren't in the port list, such as a pseudo-terminal of QEMU, Renode or socat."
                    .into(),
            ),
            placeholder: example.into(),
            confirm: "Open".into(),
            mono: true,
            ..Question::default()
        };
        let open = move |path: &str, _: &mut Window, cx: &mut App| {
            let session = workspace.update(cx, |workspace, cx| workspace.open_path(path, cx))?;
            connect(&session, cx);
            Ok(())
        };
        ask_for_text(question, open, window, cx);
    }

    fn bluetooth_devices(&mut self, _: &BluetoothDevices, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        let sheet = cx.new(|cx| BleSheet::new(workspace, cx));
        open_sheet(&sheet, px(600.), window, cx);
    }

    /// Opens the sheet to send `files` or receive.
    pub fn transfer(&mut self, direction: Direction, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let workspace = self.workspace.clone();
        let sheet = cx.new(|cx| TransferSheet::new(workspace, session, direction, files, cx));
        open_sheet(&sheet, px(520.), window, cx);
    }

    pub fn session_settings(&mut self, tab: Tab, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.session(cx) else { return };
        let workspace = self.workspace.clone();
        let sheet = cx.new(|cx| SessionSettingsSheet::new(workspace, session, tab, window, cx));
        open_sheet(&sheet, px(560.), window, cx);
    }

    /// Finding works from anywhere in the window, not only while the terminal has the keyboard.
    fn in_terminal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut TerminalView, &mut Window, &mut Context<TerminalView>),
    ) {
        if let Some(terminal) = self.session_view().map(|view| view.read(cx).terminal().clone()) {
            terminal.update(cx, |terminal, cx| act(terminal, window, cx));
        }
    }

    /// The commands that act on the ports and the selected session.
    fn session_commands(&self, element: Stateful<Div>, cx: &Context<Self>) -> Stateful<Div> {
        /// `on_action` for a command that only does something to the session.
        macro_rules! session {
            ($element:expr, $($action:ty => |$session:ident| $act:expr),+ $(,)?) => {
                $element$(.on_action(cx.listener(|this, _: &$action, _, cx| {
                    this.with_session(cx, |$session| { $act; });
                })))+
            };
        }
        session!(element,
            ToggleConnection => |session| session.toggle_connection(),
            SendBreak => |session| session.send_break(false),
            SendLongBreak => |session| session.send_break(true),
            ToggleDtr => |session| session.set_dtr(!session.modem().dtr),
            ToggleRts => |session| session.set_rts(!session.modem().rts),
            PulseDtr => |session| session.pulse_dtr(),
            PulseRts => |session| session.pulse_rts(),
            ResetElapsedTimer => |session| session.reset_elapsed_timer(),
            ClearScreen => |session| session.clear_screen(),
            ClearScrollback => |session| session.clear_scrollback(),
            ResetTerminal => |session| session.reset_terminal(),
            ResetByteCounters => |session| session.reset_counts(),
            ToggleLog => |session| session.toggle_log(),
            TogglePauseLog => |session| session.toggle_log_pause(),
        )
        .on_action(cx.listener(|this, SetTimestamps(mode): &SetTimestamps, _, cx| {
            this.with_session(cx, |session| session.set_timestamps(*mode));
        }))
        .on_action(cx.listener(|this, _: &ShowLog, _, cx| this.workspace.read(cx).show_log(cx)))
        .on_action(cx.listener(|this, _: &RescanPorts, _, cx| this.workspace.read(cx).rescan()))
        .on_action(cx.listener(|this, _: &SelectNextPort, _, cx| {
            this.workspace.update(cx, |workspace, cx| workspace.select_beside(1, cx));
        }))
        .on_action(cx.listener(|this, _: &SelectPreviousPort, _, cx| {
            this.workspace.update(cx, |workspace, cx| workspace.select_beside(-1, cx));
        }))
        .on_action(cx.listener(|this, _: &ToggleSendBar, _, cx| {
            this.workspace.update(cx, |workspace, cx| workspace.change_panes(|panes| panes.send_bar ^= true, cx));
        }))
        .on_action(cx.listener(|this, _: &ToggleHexView, _, cx| {
            this.workspace.update(cx, |workspace, cx| workspace.change_panes(|panes| panes.hex ^= true, cx));
        }))
        .on_action(cx.listener(Self::open_device_path))
        .on_action(cx.listener(Self::bluetooth_devices))
        .on_action(cx.listener(|this, _: &SendFile, window, cx| this.transfer(Direction::Sent, Vec::new(), window, cx)))
        .on_action(
            cx.listener(|this, _: &ReceiveFile, window, cx| this.transfer(Direction::Received, Vec::new(), window, cx)),
        )
        .on_action(
            cx.listener(|this, _: &OpenSessionSettings, window, cx| this.session_settings(Tab::Connection, window, cx)),
        )
        .on_action(cx.listener(|this, _: &OpenSettings, _, cx| settings_window::open(&this.workspace, cx)))
        .on_action(cx.listener(|this, action: &Find, window, cx| {
            this.in_terminal(window, cx, |terminal, window, cx| terminal.find(action, window, cx));
        }))
        .on_action(cx.listener(|this, action: &FindNext, window, cx| {
            this.in_terminal(window, cx, |terminal, window, cx| terminal.find_next(action, window, cx));
        }))
        .on_action(cx.listener(|this, action: &FindPrevious, window, cx| {
            this.in_terminal(window, cx, |terminal, window, cx| terminal.find_previous(action, window, cx));
        }))
    }

    /// What is shown while no port is selected.
    fn nothing_selected(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (title, detail) = if !self.workspace.read(cx).has_ports(cx) {
            (
                "No serial ports found",
                "Plug in a USB serial adapter or a development board. Its ports appear in the sidebar.",
            )
        } else if self.sidebar_hidden {
            ("Select a port", "Show the sidebar and choose a port to open its terminal.")
        } else {
            ("Select a port", "Choose a port in the sidebar to open its terminal.")
        };
        card(cx).size_full().child(
            h_flex().size_full().justify_center().child(
                v_flex()
                    .items_center()
                    .gap(px(16.))
                    .child(Symbol::NoPorts.sized(30.).text_color(palette(cx).faint))
                    .child(empty_note(title, detail, cx))
                    // The bar above is taller than the one below; this puts the note in the middle of the window.
                    .child(div().h(px(20.))),
            ),
        )
    }

    /// How the window is now.
    pub fn placement(&self, window: &Window, cx: &App) -> Placement {
        // Zero while it is hidden, and nothing before it is first drawn.
        let shown = self.panes.read(cx).sizes().first().copied().filter(|width| *width >= SIDEBAR_WIDTHS.start);
        Placement {
            bounds: Some(window.window_bounds()),
            display: window.display(cx).and_then(|display| display.uuid().ok()),
            sidebar_width: shown.map_or(self.sidebar_width, |width| width.min(SIDEBAR_WIDTHS.end)),
            sidebar_hidden: self.sidebar_hidden,
        }
    }

    pub fn sidebar_hidden(&self) -> bool {
        self.sidebar_hidden
    }

    fn toggle_sidebar(&mut self, _: &ToggleSidebar, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar_width = self.placement(window, cx).sidebar_width;
        self.sidebar_hidden = !self.sidebar_hidden;
        let hidden = self.sidebar_hidden;
        if hidden {
            self.sidebar.update(cx, |sidebar, cx| sidebar.clear_filter(window, cx));
        }
        self.remember_placement(window, cx);
        actions::update_menus(cx, |menus| menus.sidebar_hidden = hidden);
        cx.notify();
    }

    fn about(&mut self, _: &About, window: &mut Window, cx: &mut Context<Self>) {
        if !window.has_active_dialog(cx) {
            let text = "A serial terminal for embedded engineers, on macOS, Windows and Linux.";
            tell(concat!("Baudfox ", env!("CARGO_PKG_VERSION")), text, window, cx);
        }
    }
}

impl Focusable for MainWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MainWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);
        let content = v_flex()
            .size_full()
            .min_w_0()
            .child(self.top_bar.clone())
            .child(div().flex_1().min_h_0().px(PAGE).child(match self.session_view() {
                Some(view) => view.clone().into_any_element(),
                None => self.nothing_selected(cx).into_any_element(),
            }))
            .child(self.status_bar.clone());
        let this = cx.weak_entity();
        let panes = h_resizable("panes")
            .with_state(&self.panes)
            .on_resize(move |_, window, cx| {
                let _ = this.update(cx, |this, cx| this.remember_placement(window, cx));
            })
            .child(
                resizable_panel()
                    .fixed()
                    .size(self.sidebar_width)
                    .size_range(sidebar_widths(window))
                    .visible(!self.sidebar_hidden)
                    .child(self.sidebar.clone()),
            )
            .child(resizable_panel().size_range(CONTENT_MIN_WIDTH..Pixels::MAX).child(content));
        let root =
            round_corners(v_flex(), WindowCorners { top: true, bottom_left: true, bottom_right: true }, window, cx)
                .id("main-window");
        self.session_commands(root, cx)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::toggle_sidebar))
            .on_action(cx.listener(Self::about))
            .on_action(|_: &CloseWindow, window, cx| crate::app::close_window(window, cx))
            .on_action(|_: &ToggleFullScreen, window, _| window.toggle_fullscreen())
            .when(self.chrome == Chrome::Native, |this| {
                this.on_action(|_: &MinimizeWindow, window, _| window.minimize_window())
                    .on_action(|_: &ZoomWindow, window, _| window.zoom_window())
            })
            .size_full()
            .bg(palette.bg)
            .text_color(palette.fg)
            .children(self.menu_bar.clone())
            .child(div().flex_1().min_h_0().child(panes))
    }
}
