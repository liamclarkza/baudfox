//! The bar under the content: state of the connection, control lines, problems, log and byte counters.

use baudfox_core::ports::PortKind;
use baudfox_session::{State, byte_count};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::h_flex;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};

use crate::actions::{ShowLog, ToggleDtr, ToggleRts};
use crate::icons::Symbol;
use crate::theme::{ROW_INSET, STATUS_BAR, TEXT_CAPTION, palette};
use crate::widgets::{StatusDot, Tone, bar_divider, line_light, line_switch};
use crate::workspace::Workspace;

pub struct StatusBar {
    workspace: Entity<Workspace>,
    _follow: Subscription,
}

impl StatusBar {
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let follow = cx.observe(&workspace, |_, _, cx| cx.notify());
        Self { workspace, _follow: follow }
    }
}

/// The colour of a state, here and in the sidebar.
pub fn tone(state: &State) -> Tone {
    match state {
        State::Closed => Tone::Quiet,
        State::Connecting | State::Waiting => Tone::Busy,
        State::Open => Tone::Good,
        State::Failed(_) => Tone::Bad,
    }
}

fn tip(text: impl Into<SharedString>) -> impl Fn(&mut Window, &mut gpui_kit::App) -> gpui_kit::AnyView {
    let text = text.into();
    move |window, cx| Tooltip::new(text.clone()).build(window, cx)
}

impl Render for StatusBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);
        let bar = h_flex()
            .id("status-bar")
            .test_support()
            .flex_none()
            .w_full()
            .h(STATUS_BAR)
            .px(ROW_INSET)
            .gap(px(12.))
            .text_size(TEXT_CAPTION)
            .text_color(palette.muted);
        let Some(session) = self.workspace.read(cx).selected_session().cloned() else { return bar };
        let this = session.read(cx);
        let text: SharedString = match this.state() {
            State::Open if this.supports_line_control() => this.settings().line.summary().into(),
            State::Open => "Connected".into(),
            State::Connecting => "Connecting".into(),
            State::Waiting => "Waiting".into(),
            State::Failed(_) => "Error".into(),
            State::Closed => "Disconnected".into(),
        };
        let state = h_flex()
            .id("state")
            .test_support()
            .flex_none()
            .gap(px(5.))
            .child(StatusDot(tone(this.state())))
            .child(div().text_color(palette.fg1).child(text));
        let (modem, open) = (this.modem(), this.is_open());
        let lines = if let PortKind::BluetoothLe { profile, .. } = &this.port().kind {
            let name =
                profile.as_ref().map_or("Bluetooth LE".into(), |profile| SharedString::from(profile.name.clone()));
            h_flex().flex_none().gap(px(5.)).child(Symbol::Bluetooth.sized(12.)).child(name)
        } else {
            let lights = [("CTS", modem.cts), ("DSR", modem.dsr), ("DCD", modem.dcd), ("RI", modem.ri)];
            let switch = |name, on: bool, action: fn() -> Box<dyn gpui_kit::Action>| {
                line_switch(name, on, cx)
                    .tooltip(move |window, cx| {
                        let verb = if on { "Clear" } else { "Set" };
                        Tooltip::new(format!("{verb} {name}")).action(&*action(), None).build(window, cx)
                    })
                    .map(|switch| {
                        if open {
                            switch.on_click(move |_, window, cx| window.dispatch_action(action(), cx))
                        } else {
                            switch.opacity(0.5)
                        }
                    })
            };
            h_flex()
                .flex_none()
                .gap(px(12.))
                .child(
                    h_flex()
                        .id("input-lines")
                        .test_support()
                        .gap(px(8.))
                        .children(lights.map(|(name, on)| line_light(name, on, cx))),
                )
                .child(bar_divider(px(12.), cx))
                .child(
                    h_flex()
                        .id("output-lines")
                        .test_support()
                        .gap(px(4.))
                        .child(switch("DTR", modem.dtr, || Box::new(ToggleDtr)))
                        .child(switch("RTS", modem.rts, || Box::new(ToggleRts))),
                )
        };
        let problem = this.problem().map(|problem| {
            let text = SharedString::from(problem.text().to_owned());
            let session = session.clone();
            h_flex()
                .id("problem")
                .min_w_0()
                .gap(px(5.))
                .text_color(palette.warn)
                .cursor_pointer()
                .child(Symbol::Warning.sized(12.).text_color(palette.warn))
                .child(div().min_w_0().truncate().child(text.clone()))
                .tooltip(tip(format!("{text}\nClick to dismiss.")))
                .on_click(move |_, _, cx| {
                    session.update(cx, |session, cx| {
                        session.dismiss_problem();
                        cx.notify();
                    });
                })
        });
        let log = this.log_file().map(|file| {
            let paused = this.log_is_paused();
            let color = if paused { palette.muted } else { palette.warn };
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            h_flex()
                .id("log-file")
                .test_support()
                .min_w(px(60.))
                .max_w(px(240.))
                .gap(px(5.))
                .text_color(color)
                .cursor_pointer()
                .child(if paused { Symbol::PauseLog } else { Symbol::StartLog }.sized(12.).text_color(color))
                .child(div().min_w_0().truncate().text_ellipsis_middle().child(name))
                .tooltip(tip(format!("Logging to {}\nClick to show the file.", file.display())))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(ShowLog), cx))
        });
        let (received, sent) = this.counts();
        let count =
            |symbol: Symbol, count| h_flex().flex_none().gap(px(3.)).child(symbol.sized(11.)).child(byte_count(count));
        let counts = h_flex()
            .id("byte-counts")
            .test_support()
            .flex_none()
            .gap(px(12.))
            .child(count(Symbol::Received, received))
            .child(count(Symbol::Sent, sent))
            .tooltip(tip("Bytes received and sent"));
        bar.child(state)
            .child(bar_divider(px(12.), cx))
            .child(lines)
            .child(div().flex_1().min_w(px(0.)))
            .when_some(problem, |bar, problem| bar.child(problem).child(bar_divider(px(12.), cx)))
            .when_some(log, |bar, log| bar.child(log).child(bar_divider(px(12.), cx)))
            .child(counts)
    }
}
