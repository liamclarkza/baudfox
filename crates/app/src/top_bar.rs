//! The bar over the content: what is connected, and the controls used most.

use baudfox_core::settings::{Choice as _, LineSettings, TimestampMode};
use baudfox_session::{Session, State};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Entity, EventEmitter, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};

use crate::actions::{self, *};
use crate::icons::Symbol;
use crate::theme::{PAGE, TEXT_BODY, TEXT_LABEL, mono, palette};
use crate::title_bar::{self, Chrome};
use crate::widgets::{
    IconToggles, bar_divider, button, command, disable, icon_alert_button, icon_button, icon_toggle, long_menu,
    primary_button, with_shortcut,
};
use crate::workspace::Workspace;

pub struct TopBar {
    chrome: Chrome,
    workspace: Entity<Workspace>,
    _follow: Subscription,
}

/// A baud rate that is not in the menu is wanted.
pub struct CustomBaudRate;

impl EventEmitter<CustomBaudRate> for TopBar {}

impl TopBar {
    pub fn new(chrome: Chrome, workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let follow = cx.observe(&workspace, |_, _, cx| cx.notify());
        Self { chrome, workspace, _follow: follow }
    }

    /// Shows the line settings, over a menu of baud rates.
    fn baud_rate(&self, session: &Entity<Session>, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (now, summary) = {
            let line = &session.read(cx).settings().line;
            (line.baud_rate, line.summary())
        };
        let (this, session) = (cx.weak_entity(), session.clone());
        button("baud-rate", summary)
            .pl(px(10.))
            .pr(px(8.))
            .font_family(mono(cx))
            .dropdown_caret(true)
            .tooltip("Baud Rate")
            .dropdown_menu(move |menu, window, _| {
                let this = this.clone();
                let menu = LineSettings::STANDARD_BAUD_RATES.iter().fold(long_menu(menu, window), |menu, &rate| {
                    let session = session.clone();
                    menu.item(PopupMenuItem::new(rate.to_string()).checked(rate == now).on_click(move |_, _, cx| {
                        session.update(cx, |session, cx| {
                            session.set_baud_rate(rate);
                            cx.notify();
                        });
                    }))
                });
                menu.separator().item(PopupMenuItem::new("Custom…").on_click(move |_, _, cx| {
                    let _ = this.update(cx, |_, cx| cx.emit(CustomBaudRate));
                }))
            })
    }

    fn controls(&self, session: &Entity<Session>, window: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let panes = self.workspace.read(cx).panes();
        let state = session.read(cx);
        let open = state.is_open();
        let timestamps = state.settings().terminal.timestamps;
        let (logging, line_control) = (state.log_file().is_some(), state.supports_line_control());
        let log_button = if logging {
            command(icon_alert_button("log", Symbol::StopLog, cx), "Stop Log", ToggleLog)
        } else {
            command(icon_button("log", Symbol::StartLog, cx), "Start Log", ToggleLog)
        };
        let (title, symbol, main) = match state.state() {
            State::Open => ("Disconnect", Symbol::Disconnect, false),
            State::Connecting | State::Waiting => ("Stop", Symbol::Disconnect, false),
            State::Closed | State::Failed(_) => ("Connect", Symbol::Connect, true),
        };
        let connect = if main { primary_button("connect", title) } else { button("connect", title) };
        let workspace = self.workspace.clone();
        h_flex()
            .flex_none()
            .gap(px(8.))
            .when(line_control, |bar| bar.child(self.baud_rate(session, cx)))
            .child(command(
                icon_button("session-settings", Symbol::SessionSettings, cx),
                "Session Settings",
                OpenSessionSettings,
            ))
            .child(bar_divider(px(16.), cx).mx(px(2.)))
            .when(line_control, |bar| {
                bar.child(command(
                    disable(icon_button("break", Symbol::Break, cx), false, cx)
                        .when(!open, |button| gpui_kit::component::Disableable::disabled(button, true)),
                    "Send Break",
                    SendBreak,
                ))
            })
            .child(
                icon_toggle("timestamps", Symbol::Timestamps, timestamps != TimestampMode::Off, cx)
                    .tooltip(format!("Timestamps: {}", timestamps.label()))
                    .dropdown_menu(move |menu, _, _| {
                        let menu = TimestampMode::ALL.iter().fold(menu, |menu, mode| {
                            menu.menu_with_check(mode.label(), *mode == timestamps, Box::new(SetTimestamps(*mode)))
                        });
                        menu.separator().menu("Reset Elapsed Timer", Box::new(ResetElapsedTimer))
                    }),
            )
            .child(
                gpui_kit::component::Disableable::disabled(icon_button("transfer", Symbol::Transfer, cx), !open)
                    .tooltip("File Transfer")
                    .dropdown_menu(|menu, _, _| {
                        menu.menu("Send Files…", Box::new(SendFile)).menu("Receive Files…", Box::new(ReceiveFile))
                    }),
            )
            .child(
                IconToggles::new("panes")
                    .item(Symbol::HexView, with_shortcut("Hex View", &ToggleHexView, window), panes.hex)
                    .item(Symbol::SendBar, with_shortcut("Send Bar", &ToggleSendBar, window), panes.send_bar)
                    .on_change(move |&(index, on), _, cx| {
                        workspace.update(cx, |workspace, cx| {
                            workspace.change_panes(
                                |panes| if index == 0 { panes.hex = on } else { panes.send_bar = on },
                                cx,
                            );
                        });
                    }),
            )
            .child(log_button)
            .child(command(icon_button("clear", Symbol::ClearScreen, cx), "Clear Screen", ClearScreen))
            // The button has no space of its own at its side, as the icons have.
            .child(bar_divider(px(16.), cx).ml(px(2.)).mr(px(8.)))
            .child(command(connect, title, ToggleConnection).icon(symbol.sized(10.)).min_w(px(112.)))
    }
}

impl Render for TopBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let sidebar_hidden = actions::menu_state(cx).sidebar_hidden;
        let session = self.workspace.read(cx).selected_session().cloned();
        let (name, path) = session.as_ref().map_or_else(Default::default, |session| {
            let session = session.read(cx);
            let path: SharedString = match &session.port().kind {
                baudfox_core::ports::PortKind::BluetoothLe { profile, .. } => {
                    profile.as_ref().map_or("Bluetooth LE".into(), |profile| profile.name.clone().into())
                }
                _ => session.port().path.clone().into(),
            };
            (SharedString::from(session.name()), path)
        });
        // Where there is little room, the path goes first.
        let mut path_text = div().min_w_0().truncate().text_size(TEXT_LABEL).text_color(palette(cx).muted);
        path_text.style().flex_shrink = Some(1000.);
        let title = h_flex()
            .id("device-name")
            .test_support()
            .min_w_0()
            .flex_1()
            .gap(px(8.))
            .when(sidebar_hidden, |bar| {
                bar.child(command(icon_button("show-sidebar", Symbol::Sidebar, cx), "Show Sidebar", ToggleSidebar))
            })
            .when(path == name, |bar| bar)
            .child(
                div().min_w_0().truncate().text_size(TEXT_BODY).font_weight(FontWeight::SEMIBOLD).child(name.clone()),
            )
            .when(path != name, |bar| bar.child(path_text.child(path)));
        let controls = session.map(|session| self.controls(&session, window, cx));
        title_bar::top_bar(
            "top-bar",
            self.chrome,
            sidebar_hidden,
            PAGE,
            h_flex().size_full().gap(px(8.)).child(title).children(controls),
            window,
        )
    }
}
