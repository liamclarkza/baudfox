//! One of every widget, in each of its states, to look at with the screenshot tool. The app itself never shows this.

use baudfox_core::settings::{FlowControl, LineSettings, Parity, SendMode, StopBits};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::input::InputState;
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Window, div, px,
};

use crate::actions::SendBreak;
use crate::icons::Symbol;
use crate::sidebar::PortRow;
use crate::theme::{Appearance, RADIUS_XS, SHEET_INSET, TEXT_CAPTION, TEXT_LABEL, mono, palette};
use crate::widgets::*;

/// The widgets, with the values they were last set to.
pub struct Gallery {
    parity: Parity,
    stop_bits: StopBits,
    flow_control: FlowControl,
    baud_rate: u32,
    delay: u32,
    reconnect: bool,
    panes: [bool; 2],
    empty: Entity<InputState>,
    filled: Entity<InputState>,
}

impl Gallery {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            parity: Parity::None,
            stop_bits: StopBits::One,
            flow_control: FlowControl::None,
            baud_rate: LineSettings::DEFAULT_BAUD_RATE,
            delay: 250,
            reconnect: true,
            panes: [true, false],
            empty: cx.new(|cx| InputState::new(window, cx).placeholder("e.g. 1000000")),
            filled: cx.new(|cx| InputState::new(window, cx).default_value("Router console")),
        }
    }

    pub fn parity(&self) -> Parity {
        self.parity
    }

    pub fn flow_control(&self) -> FlowControl {
        self.flow_control
    }

    pub fn delay(&self) -> u32 {
        self.delay
    }

    pub fn reconnect(&self) -> bool {
        self.reconnect
    }

    pub fn panes(&self) -> [bool; 2] {
        self.panes
    }
}

/// Keeps what a widget asked for and draws again.
macro_rules! set {
    ($cx:ident, $field:ident) => {
        $cx.listener(|this: &mut Gallery, value, _, cx| {
            this.$field = *value;
            cx.notify();
        })
    };
}

fn group(name: &'static str, cx: &App) -> Div {
    v_flex().gap(px(8.)).child(div().text_size(TEXT_CAPTION).text_color(palette(cx).muted).child(name))
}

fn line() -> Div {
    h_flex().gap(px(8.)).flex_wrap()
}

impl Gallery {
    fn buttons(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let icons = [Symbol::SessionSettings, Symbol::Break, Symbol::ClearScreen];
        vec![
            group("Buttons", cx)
                .child(
                    line()
                        .child(button("plain", "Restore Defaults"))
                        .child(primary_button("primary", "Apply"))
                        .child(danger_button("danger", "Forget"))
                        .child(ghost_button("ghost", "Show details", cx)),
                )
                .child(
                    line()
                        .child(disable(button("plain-off", "Restore Defaults"), true, cx))
                        .child(disable(primary_button("primary-off", "Apply"), true, cx))
                        .child(disable(danger_button("danger-off", "Forget"), true, cx))
                        .child(large(primary_button("large", "Connect"))),
                )
                .into_any_element(),
            group("Icon buttons: plain, on, in use, disabled; a pair of toggles, and disabled", cx)
                .child(
                    line()
                        .children(icons.map(|symbol| icon_button(format!("{symbol:?}"), symbol, cx)))
                        .child(bar_divider(px(16.), cx))
                        .child(icon_toggle("on", Symbol::Timestamps, true, cx))
                        .child(icon_alert_button("log", Symbol::StopLog, cx))
                        .child(command(icon_button("off", Symbol::Break, cx).disabled(true), "Send Break", SendBreak))
                        .child(bar_divider(px(16.), cx))
                        .child(
                            IconToggles::new("panes")
                                .item(Symbol::HexView, "Hex view", self.panes[0])
                                .item(Symbol::SendBar, "Send bar", self.panes[1])
                                .on_change(cx.listener(|this, (index, on): &(usize, bool), _, cx| {
                                    this.panes[*index] = *on;
                                    cx.notify();
                                })),
                        )
                        .child(
                            IconToggles::new("panes-off")
                                .item(Symbol::HexView, "Hex view, disabled", true)
                                .item(Symbol::SendBar, "Send bar, disabled", false)
                                .disabled(true),
                        ),
                )
                .into_any_element(),
            group("Icons", cx)
                .child(
                    line()
                        .gap(px(12.))
                        .children(Symbol::ALL.iter().map(|symbol| symbol.icon().text_color(palette(cx).fg1))),
                )
                .into_any_element(),
        ]
    }

    fn states(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let tones = [Tone::Good, Tone::Busy, Tone::Bad, Tone::Quiet];
        vec![
            group("Status", cx)
                .child(
                    line().children(tones.map(StatusDot)).child(bar_divider(px(12.), cx)).children(
                        [Pill::new("Connected"), Pill::new("Waiting"), Pill::new("Error"), Pill::new("Default")]
                            .into_iter()
                            .zip(tones)
                            .map(|(pill, tone)| pill.tone(tone)),
                    ),
                )
                .child(
                    line()
                        .child(line_light("CTS", true, cx))
                        .child(line_light("DSR", false, cx))
                        .child(line_switch("DTR", true, cx))
                        .child(line_switch("RTS", false, cx))
                        .child(Pill::new("115200 8N1").mono()),
                )
                .child(note("Baud rate does not apply to Bluetooth LE.", Tone::Quiet, cx))
                .child(note("No device at /dev/ttys009", Tone::Bad, cx))
                .into_any_element(),
            group("Banners", cx)
                .child(
                    line().child(
                        Banner::busy("Device disconnected. Waiting for it to return…").action("Stop", |_, _, _| {}),
                    ),
                )
                .child(
                    line()
                        .child(Banner::error("The port is in use by screen (PID 4242).").action("Retry", |_, _, _| {})),
                )
                .child(line().child(Banner::error("The device refused these settings.")))
                .into_any_element(),
            group("Sidebar rows", cx)
                .child(
                    v_flex()
                        .w(px(264.))
                        .p(px(8.))
                        .gap(px(2.))
                        .bg(palette(cx).bg1)
                        .child(PortRow::new("row-1", Symbol::Usb, "VCOM 0").detail("usbmodem-demo-1"))
                        .child(
                            PortRow::new("row-2", Symbol::Bluetooth, "Demo UART with quite a long name")
                                .detail("Nordic UART (NUS)")
                                .selected(true)
                                .logging(true)
                                .status(Tone::Good),
                        )
                        .child(PortRow::new("row-3", Symbol::Port, "ttys004").detail("ttys004").status(Tone::Busy)),
                )
                .into_any_element(),
            group("Surfaces: every radius is the one around it less the space between", cx)
                .child(card(cx).p(px(6.)).child(div().h(px(28.)).rounded(RADIUS_XS).bg(palette(cx).bg2)))
                .into_any_element(),
        ]
    }

    fn form(&self, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rates = LineSettings::STANDARD_BAUD_RATES.iter().map(|rate| (*rate, SharedString::from(rate.to_string())));
        let tabs = [(0, "Line".into()), (1, "Terminal".into()), (2, "Device".into())];
        vec![
            SheetHeader::new("Session Settings")
                .subtitle("Demo device")
                .child(Segmented::new("tabs", tabs, 0))
                .into_any_element(),
            form()
                .child(
                    FormSection::new()
                        .footer("Choose Custom to type any baud rate. Rates that are not standard work only if the adapter supports them.")
                        .child(
                            FormRow::new("Baud rate")
                                .child(Picker::new("baud", rates, self.baud_rate).mono().on_change(set!(cx, baud_rate))),
                        )
                        .child(text_row("Custom rate", &self.empty, px(120.), window, cx))
                        .child(FormRow::new("Parity").child(
                            Segmented::choices("parity", self.parity).label("Parity").on_change(set!(cx, parity)),
                        ))
                        .child(FormRow::new("Stop bits").child(
                            Segmented::choices("stop-bits", self.stop_bits).label("Stop bits").on_change(set!(cx, stop_bits)),
                        ))
                        .child(FormRow::new("Flow control").child(
                            Picker::choices("flow-control", self.flow_control).on_change(set!(cx, flow_control)),
                        ))
                        .child(
                            FormRow::new("Send mode")
                                .child(Segmented::choices("send-mode", SendMode::Interactive))
                                .child(Segmented::choices("send-mode-off", SendMode::Interactive).disabled(true)),
                        )
                        .child(
                            FormRow::new("Flow control, disabled")
                                .child(Picker::choices("flow-on", FlowControl::XonXoff))
                                .child(Picker::choices("flow-off", FlowControl::XonXoff).disabled(true)),
                        ),
                )
                .child(
                    FormSection::new()
                        .title("Behaviour")
                        .child(switch_row("reconnect", "Reconnect when a device returns", self.reconnect, set!(cx, reconnect)))
                        .child(
                            switch_row("system-ports", "Hide system ports", false, |_, _, _| {})
                                .detail("Bluetooth-Incoming-Port, debug-console"),
                        )
                        .child(FormRow::new("Break duration").child(
                            NumberStepper::new("break-duration", self.delay, 10..=5000).step(10).unit("ms").on_change(set!(cx, delay)),
                        ))
                        .child(
                            FormRow::new("At the end of its range")
                                .child(NumberStepper::new("at-end", 0, 0..=1000).unit("ms")),
                        )
                        .child(FormRow::new("Appearance").child(Segmented::choices("appearance", Appearance::System))),
                )
                .child(
                    FormSection::new()
                        .title("Device information")
                        .child(text_row("Name", &self.filled, px(240.), window, cx))
                        .child(info_row("Path", Some("/dev/cu.usbmodem-demo-1".into()), cx))
                        .child(info_row("Identifier", Some("usb:0000:0000:sn=a-serial-number-that-is-much-too-long-for-the-row-it-is-in".into()), cx))
                        .child(info_row("Manufacturer", None, cx)),
                )
                .child(large_field(&self.filled, window, cx).font_family(mono(cx)))
                .into_any_element(),
            SheetFooter::new()
                .leading(Picker::new("profiles", [((), "None".into())], ()).shown("Profiles"))
                .leading(button("defaults", "Restore Defaults"))
                .child(button("cancel", "Cancel"))
                .child(primary_button("apply", "Apply"))
                .into_any_element(),
        ]
    }
}

impl Render for Gallery {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let left: Vec<AnyElement> = self.buttons(cx).into_iter().chain(self.states(cx)).collect();
        let right = self.form(window, cx);
        h_flex()
            .size_full()
            .items_start()
            .bg(palette(cx).bg)
            .text_color(palette(cx).fg)
            .child(v_flex().w(px(440.)).p(px(20.)).gap(px(24.)).children(left))
            .child(v_flex().flex_1().min_w_0().border_l_1().border_color(palette(cx).rule).children(right))
    }
}

/// A small sheet with nothing behind it, as a model for the real ones: a field, what is wrong with it, two buttons.
/// Whoever opens it subscribes to [`PathEntered`].
pub struct SampleSheet {
    path: Entity<InputState>,
}

/// What was typed in a [`SampleSheet`] whose main button was pressed.
#[derive(Clone, Debug, PartialEq)]
pub struct PathEntered(pub SharedString);

impl EventEmitter<PathEntered> for SampleSheet {}

impl SampleSheet {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { path: cx.new(|cx| InputState::new(window, cx).placeholder("/dev/ttys004")) }
    }
}

impl Sheet for SampleSheet {
    fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let path = self.path.read(cx).value();
        if path.is_empty() {
            return false;
        }
        cx.emit(PathEntered(path));
        true
    }
}

impl Render for SampleSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nothing_entered = self.path.read(cx).value().is_empty();
        v_flex()
            .child(SheetHeader::new("Open Device Path"))
            .child(
                v_flex()
                    .px(SHEET_INSET)
                    .pb(SHEET_INSET)
                    .gap(px(14.))
                    .child(div().text_size(TEXT_LABEL).text_color(palette(cx).muted).child(
                        "For serial devices that aren't in the port list, such as a pty from QEMU, Renode or socat.",
                    ))
                    .child(large_field(&self.path, window, cx).font_family(mono(cx)))
                    .child(note("No device at /dev/ttys009", Tone::Bad, cx)),
            )
            .child(
                SheetFooter::new()
                    .child(button("cancel", "Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(disable(primary_button("open", "Open"), nothing_entered, cx).on_click(confirm_sheet(cx))),
            )
    }
}
