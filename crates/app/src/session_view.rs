//! The content area: the terminal and what lies beside, over and under it.

use std::time::Duration;

use baudfox_core::settings::SendMode;
use baudfox_session::{Session, State};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel};
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, ExternalPaths, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, Styled as _, Subscription, Window, div, px,
};

use crate::actions::ToggleConnection;
use crate::hex_pane::HexPane;
use crate::icons::Symbol;
use crate::input_bars::{LineInput, SendBar};
use crate::terminal_view::{TerminalView, TypedInLineMode};
use crate::theme::{RADIUS_MD, TEXT_LABEL, TEXT_TITLE, palette};
use crate::transfer_card::transfer_card;
use crate::widgets::{Banner, card, empty_note};
use crate::workspace::{Panes, Workspace};

/// Between the cards.
const GAP: Pixels = px(8.);
const HEX_WIDTHS: std::ops::Range<Pixels> = px(280.)..px(900.);
const TERMINAL_MIN_WIDTH: Pixels = px(280.);

/// Files were dropped on the terminal.
pub struct FilesDropped(pub Vec<std::path::PathBuf>);

pub struct SessionView {
    workspace: Entity<Workspace>,
    session: Entity<Session>,
    terminal: Entity<TerminalView>,
    hex: Entity<HexPane>,
    line_input: Entity<LineInput>,
    send_bar: Entity<SendBar>,
    split: Entity<ResizableState>,
    shown: Panes,
    send_mode: SendMode,
    _follow: Vec<Subscription>,
}

impl EventEmitter<FilesDropped> for SessionView {}

impl SessionView {
    pub fn new(
        workspace: Entity<Workspace>,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let terminal = cx.new(|cx| TerminalView::new(workspace.clone(), session.clone(), window, cx));
        let line_input = cx.new(|cx| LineInput::new(session.clone(), window, cx));
        let follow = vec![
            cx.observe_in(&session, window, |this, _, window, cx| this.session_changed(window, cx)),
            cx.observe_in(&workspace, window, |this, _, window, cx| this.panes_changed(window, cx)),
            cx.subscribe_in(&terminal, window, |this, _, TypedInLineMode(text), window, cx| {
                this.line_input.update(cx, |line, cx| line.insert(text, window, cx));
            }),
        ];
        Self {
            hex: cx.new(|cx| HexPane::new(session.clone(), cx)),
            send_bar: cx.new(|cx| SendBar::new(workspace.clone(), session.clone(), window, cx)),
            split: cx.new(|_| ResizableState::default()),
            shown: Panes::default(),
            send_mode: session.read(cx).settings().terminal.send_mode,
            workspace,
            session,
            terminal,
            line_input,
            _follow: follow,
        }
    }

    pub fn terminal(&self) -> &Entity<TerminalView> {
        &self.terminal
    }

    pub fn send_bar(&self) -> &Entity<SendBar> {
        &self.send_bar
    }

    /// Gives the keyboard to where typing goes to the device.
    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.read(cx).settings().terminal.send_mode == SendMode::LineBuffered {
            self.line_input.update(cx, |line, cx| line.focus(window, cx));
        } else {
            self.terminal.focus_handle(cx).focus(window, cx);
        }
    }

    /// Typing moves to the line's field with the mode that has one, and back.
    fn session_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.session.read(cx).settings().terminal.send_mode;
        if std::mem::replace(&mut self.send_mode, mode) != mode {
            cx.spawn_in(window, async move |this, cx| {
                // The sheet that changed it first gives the keyboard back to what had it.
                cx.background_executor().timer(Duration::from_millis(100)).await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if !window.has_active_dialog(cx) {
                        this.focus(window, cx);
                    }
                });
            })
            .detach();
        }
        cx.notify();
    }

    /// The send bar takes the keyboard when it appears, and gives it back when it goes.
    fn panes_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.read(cx);
        if workspace.selection() != Some(self.session.read(cx).identity()) {
            return;
        }
        let now = workspace.panes();
        if now.send_bar && !self.shown.send_bar {
            self.send_bar.update(cx, |bar, cx| bar.focus(window, cx));
        } else if !now.send_bar && self.shown.send_bar && self.send_bar.read(cx).has_focus(window, cx) {
            self.focus(window, cx);
        }
        self.shown = now;
        cx.notify();
    }

    fn banner(&self, cx: &mut Context<Self>) -> Option<Banner> {
        let toggle = |_: &gpui_kit::ClickEvent, window: &mut Window, cx: &mut gpui_kit::App| {
            window.dispatch_action(Box::new(ToggleConnection), cx);
        };
        let session = self.session.read(cx);
        Some(match session.state() {
            State::Closed | State::Open => return None,
            State::Failed(reason) => Banner::error(reason.clone()).action("Retry", toggle),
            State::Waiting => Banner::busy("Device disconnected. Waiting for it to return…").action("Stop", toggle),
            State::Connecting => Banner::busy(format!("Connecting to {}…", session.name())).action("Stop", toggle),
        })
    }

    /// Says what to do while there is nothing to see yet.
    fn hint(&self, cx: &Context<Self>) -> Option<SharedString> {
        let session = self.session.read(cx);
        let nothing_yet = *session.state() == State::Closed
            && session.terminal().snapshot().scroll.total_lines <= session.terminal().rows()
            && session.terminal().snapshot().lines.iter().all(|line| line.text.trim().is_empty());
        nothing_yet.then(|| {
            if session.supports_line_control() {
                format!("Press Connect to open the port at {}.", session.settings().line.summary()).into()
            } else {
                "Press Connect to connect over Bluetooth LE.".into()
            }
        })
    }

    fn terminal_area(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let palette = palette(cx);
        let banner = self.banner(cx);
        let transfer = self.session.read(cx).transfer().map(|transfer| transfer_card(&self.session, transfer, cx));
        // Lies over the terminal without taking its clicks.
        let over = || div().absolute().left_0().right_0().flex().justify_center().px(px(16.));
        let hint = self.hint(cx).map(|hint| {
            h_flex()
                .absolute()
                .inset_0()
                .justify_center()
                .child(empty_note("Disconnected", hint, cx).text_size(TEXT_LABEL))
        });
        let drop = h_flex()
            .absolute()
            .inset_0()
            .justify_center()
            .gap(px(8.))
            .rounded(RADIUS_MD)
            .border_2()
            .border_dashed()
            .border_color(palette.ember)
            .bg(palette.accent_dim)
            .text_color(palette.accent)
            .text_size(TEXT_TITLE)
            .invisible()
            .group_drag_over::<ExternalPaths>("terminal-area", |style| style.visible())
            .child(Symbol::SendFile.sized(18.).text_color(palette.accent))
            .child("Drop to send");
        card(cx)
            .id("terminal-area")
            .test_support()
            .group("terminal-area")
            .relative()
            .size_full()
            .on_drop(cx.listener(|_, paths: &ExternalPaths, _, cx| cx.emit(FilesDropped(paths.paths().to_vec()))))
            .child(self.terminal.clone())
            .children(hint)
            .children(banner.map(|banner| over().top(px(12.)).child(banner)))
            .children(transfer.map(|transfer| over().bottom(px(12.)).child(transfer)))
            .child(drop)
    }

    /// Keeps the hex view as wide as the user has made it.
    fn remember_split(&self, cx: &gpui_kit::App) {
        if let Some(width) = self.split.read(cx).sizes().get(1).filter(|width| **width >= HEX_WIDTHS.start) {
            let width = f32::from(*width);
            let workspace = self.workspace.read(cx);
            if (workspace.layout().hex_pane_width - width).abs() > 0.5 {
                workspace.update_layout(|layout| layout.hex_pane_width = width);
            }
        }
    }
}

impl Render for SessionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let line_mode = self.session.read(cx).settings().terminal.send_mode == SendMode::LineBuffered;
        let terminal = self.terminal_area(cx).into_any_element();
        let upper = if self.shown.hex {
            let width = px(self.workspace.read(cx).layout().hex_pane_width);
            let this = cx.entity();
            h_resizable("session-panes")
                .with_state(&self.split)
                // The space between the cards is divider enough.
                .with_handle_appearance(std::rc::Rc::new(|_, _, _| Some(div().into_any_element())))
                .on_resize(move |_, _, cx| this.read(cx).remember_split(cx))
                .child(
                    resizable_panel()
                        .size_range(TERMINAL_MIN_WIDTH..Pixels::MAX)
                        .child(div().size_full().pr(GAP / 2.).child(terminal)),
                )
                .child(
                    resizable_panel()
                        .size(width)
                        .size_range(HEX_WIDTHS)
                        .child(div().size_full().pl(GAP / 2.).child(self.hex.clone())),
                )
                .into_any_element()
        } else {
            terminal
        };
        v_flex()
            .size_full()
            .gap(GAP)
            .child(div().flex_1().min_h_0().child(upper))
            .when(line_mode, |view| view.child(self.line_input.clone()))
            .when(self.shown.send_bar, |view| view.child(self.send_bar.clone()))
    }
}
