//! The settings of one device. Nothing changes until Apply.

use baudfox_core::ports::{Port, PortKind};
use baudfox_core::settings::{
    BackspaceKey, DataBits, Emulation, FlowControl, LineEnding, LineSettings, LineStateOnOpen, Parity, SendMode,
    SessionSettings, StopBits, TextEncoding, TextPacing, TimestampMode,
};
use baudfox_session::Session;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    AppContext as _, Context, Div, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Window, div, px,
};

use crate::actions::OpenSettings;
use crate::sheets::{Question, ask_for_text};
use crate::theme::{TEXT_LABEL, mono, palette};
use crate::widgets::{
    FormRow, FormSection, NumberStepper, Picker, Segmented, Sheet, SheetFooter, SheetHeader, button, confirm_sheet,
    field, form, info_row, primary_button, sheet_height, switch_row, text_row,
};
use crate::workspace::Workspace;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    /// Line settings, or for Bluetooth LE what the connection uses.
    Connection,
    Terminal,
    Device,
}

pub struct SessionSettingsSheet {
    workspace: Entity<Workspace>,
    session: Entity<Session>,
    draft: SessionSettings,
    tab: Tab,
    name: Entity<InputState>,
    /// The baud rate as typed, when it is not one of the menu's.
    custom_rate: Option<Entity<InputState>>,
    automatic: bool,
    _follow: Option<Subscription>,
}

impl SessionSettingsSheet {
    pub fn new(
        workspace: Entity<Workspace>,
        session: Entity<Session>,
        tab: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = session.read(cx);
        let (draft, name, auto_name) = (state.settings().clone(), state.friendly_name(), state.auto_name().to_owned());
        let automatic = workspace.read(cx).connects_automatically(state.identity());
        let name =
            cx.new(|cx| InputState::new(window, cx).placeholder(auto_name).default_value(name.unwrap_or_default()));
        let mut this = Self { workspace, session, draft, tab, name, custom_rate: None, automatic, _follow: None };
        this.follow_rate(window, cx);
        this
    }

    /// Shows the field for a rate of the user's own if the rate is not in the menu.
    fn follow_rate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if LineSettings::STANDARD_BAUD_RATES.contains(&self.draft.line.baud_rate) {
            self.custom_rate = None;
        } else {
            self.enter_rate(window, cx);
        }
    }

    fn enter_rate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.draft.line.baud_rate.to_string();
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("e.g. 1000000").default_value(now));
        self._follow = Some(cx.subscribe(&field, |this, field, event, cx| {
            if let InputEvent::Change = event
                && let Some(rate) = rate(&field.read(cx).value())
            {
                this.draft.line.baud_rate = rate;
                cx.notify();
            }
        }));
        self.custom_rate = Some(field);
    }

    fn load(&mut self, settings: SessionSettings, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = settings;
        self.follow_rate(window, cx);
        cx.notify();
    }

    // MARK: Tabs

    fn line(&self, window: &Window, cx: &Context<Self>) -> Div {
        let line = &self.draft.line;
        /// Keeps a changed setting of the line.
        macro_rules! set {
            ($field:ident) => {
                cx.listener(|this, value, _, cx| {
                    this.draft.line.$field = *value;
                    cx.notify();
                })
            };
        }
        let rates = LineSettings::STANDARD_BAUD_RATES
            .iter()
            .map(|rate| (Some(*rate), SharedString::from(rate.to_string())))
            .chain([(None, "Custom…".into())]);
        let chosen = self.custom_rate.is_none().then_some(line.baud_rate);
        let mut framing = FormSection::new()
            .footer("Choose Custom to type any baud rate. Unusual rates work only if the adapter supports them.")
            .child(FormRow::new("Baud rate").child(Picker::new("sheet-baud-rate", rates, chosen).mono().on_change(
                cx.listener(|this, rate, window, cx| {
                    match rate {
                        Some(rate) => {
                            this.draft.line.baud_rate = *rate;
                            this.custom_rate = None;
                        }
                        None => this.enter_rate(window, cx),
                    }
                    cx.notify();
                }),
            )));
        if let Some(rate) = &self.custom_rate {
            let field = field(rate, window, cx).font_family(mono(cx)).aria_label("Custom baud rate");
            framing = framing.child(
                FormRow::new("Custom rate")
                    .child(div().flex_none().w(px(120.)).child(field))
                    .child(div().text_size(TEXT_LABEL).text_color(palette(cx).muted).child("baud")),
            );
        }
        let framing = framing
            .child(
                FormRow::new("Data bits").child(
                    Segmented::<DataBits>::choices("data-bits", line.data_bits)
                        .label("Data bits")
                        .on_change(set!(data_bits)),
                ),
            )
            .child(
                FormRow::new("Parity")
                    .child(Segmented::<Parity>::choices("parity", line.parity).label("Parity").on_change(set!(parity))),
            )
            .child(
                FormRow::new("Stop bits").child(
                    Segmented::<StopBits>::choices("stop-bits", line.stop_bits)
                        .label("Stop bits")
                        .on_change(set!(stop_bits)),
                ),
            )
            .child(FormRow::new("Flow control").child(
                Picker::<FlowControl>::choices("flow-control", line.flow_control).on_change(set!(flow_control)),
            ));
        form()
            .child(framing)
            .child(
                FormSection::new()
                    .title("On connect")
                    .child(
                        FormRow::new("DTR").child(
                            Picker::<LineStateOnOpen>::choices("dtr-on-open", line.dtr_on_open)
                                .on_change(set!(dtr_on_open)),
                        ),
                    )
                    .child(
                        FormRow::new("RTS").child(
                            Picker::<LineStateOnOpen>::choices("rts-on-open", line.rts_on_open)
                                .on_change(set!(rts_on_open)),
                        ),
                    ),
            )
            .child(
                FormSection::new()
                    .title("Transmit pacing")
                    .footer("Slows sending down for devices that drop characters.")
                    .child(
                        FormRow::new("Delay after each character").child(
                            NumberStepper::new("char-delay", line.char_delay_ms, 0..=LineSettings::MAX_CHAR_DELAY_MS)
                                .unit("ms")
                                .on_change(set!(char_delay_ms)),
                        ),
                    )
                    .child(
                        FormRow::new("Delay after each line").child(
                            NumberStepper::new("line-delay", line.line_delay_ms, 0..=LineSettings::MAX_LINE_DELAY_MS)
                                .step(10)
                                .unit("ms")
                                .on_change(set!(line_delay_ms)),
                        ),
                    ),
            )
    }

    fn bluetooth(&self, port: &Port, cx: &Context<Self>) -> Div {
        let PortKind::BluetoothLe { id, profile, .. } = &port.kind else { return form() };
        let mut rows = FormSection::new()
            .footer(
                "Baud rate, framing, flow control and DTR/RTS don't apply to Bluetooth LE. To use another UART \
                 service, disconnect and choose it in Bluetooth LE Devices.",
            )
            .child(info_row("Identifier", Some(id.clone().into()), cx))
            .child(info_row(
                "UART service",
                Some(profile.as_ref().map_or("Auto-detect".into(), |profile| profile.name.clone().into())),
                cx,
            ));
        if let Some(profile) = profile {
            let uuid = |uuid| Some(baudfox_core::ble::short_uuid(uuid).into());
            rows = rows
                .child(info_row("Service UUID", uuid(profile.service), cx))
                .child(info_row("Write characteristic", uuid(profile.write), cx))
                .child(info_row("Notify characteristic", uuid(profile.notify), cx));
        }
        form().child(rows)
    }

    fn terminal(&self, cx: &Context<Self>) -> Div {
        let terminal = &self.draft.terminal;
        /// Keeps a changed setting of the terminal.
        macro_rules! set {
            ($field:ident) => {
                cx.listener(|this, value, _, cx| {
                    this.draft.terminal.$field = *value;
                    cx.notify();
                })
            };
        }
        form()
            .child(
                FormSection::new()
                    .child(FormRow::new("Emulation").child(
                        Picker::<Emulation>::choices("emulation", terminal.emulation).on_change(set!(emulation)),
                    ))
                    .child(
                        FormRow::new("Send mode").child(
                            Segmented::<SendMode>::choices("send-mode", terminal.send_mode)
                                .label("Send mode")
                                .on_change(set!(send_mode)),
                        ),
                    )
                    .child(
                        FormRow::new("Return key sends").child(
                            Segmented::<LineEnding>::choices("return-key", terminal.return_key)
                                .label("Return key sends")
                                .on_change(set!(return_key)),
                        ),
                    )
                    .child(
                        FormRow::new("Backspace key sends").child(
                            Picker::<BackspaceKey>::choices("backspace-key", terminal.backspace_key)
                                .on_change(set!(backspace_key)),
                        ),
                    )
                    .child(FormRow::new("Text encoding").child(
                        Picker::<TextEncoding>::choices("encoding", terminal.encoding).on_change(set!(encoding)),
                    ))
                    .child(
                        FormRow::new("Timestamps").child(
                            Picker::<TimestampMode>::choices("sheet-timestamps", terminal.timestamps)
                                .on_change(set!(timestamps)),
                        ),
                    ),
            )
            .child(
                FormSection::new()
                    .title("Received data")
                    .child(switch_row("lf-as-crlf", "Treat a lone LF as CRLF", terminal.lf_as_crlf, set!(lf_as_crlf)))
                    .child(switch_row("cr-as-crlf", "Treat a lone CR as CRLF", terminal.cr_as_crlf, set!(cr_as_crlf))),
            )
            .child(
                FormSection::new()
                    .title("Typed data")
                    .footer(
                        "“Wait for echo” pastes several lines one at a time, waiting for the device to echo each. \
                         Useful for pasting configuration into a router or bootloader.",
                    )
                    .child(switch_row("local-echo", "Local echo", terminal.local_echo, set!(local_echo)))
                    .child(
                        FormRow::new("Paste pacing").child(
                            Segmented::<TextPacing>::choices("text-pacing", terminal.text_pacing)
                                .label("Paste pacing")
                                .on_change(set!(text_pacing)),
                        ),
                    ),
            )
    }

    fn device(&self, port: &Port, window: &Window, cx: &Context<Self>) -> Div {
        let mut own = FormSection::new().child(text_row("Name", &self.name, px(240.), window, cx));
        if self.workspace.read(cx).offers_connecting_automatically(port) {
            own = own.child(switch_row(
                "connect-automatically",
                "Connect automatically when plugged in",
                self.automatic,
                cx.listener(|this, on, _, cx| {
                    this.automatic = *on;
                    cx.notify();
                }),
            ));
        }
        let text = |text: &Option<String>| text.clone().map(SharedString::from);
        let mut about = FormSection::new().title("Device information").footer(identity_note(port));
        match &port.kind {
            PortKind::BluetoothLe { id, profile, .. } => {
                about = about.child(info_row("Bluetooth identifier", Some(id.clone().into()), cx)).child(info_row(
                    "UART service",
                    profile.as_ref().map(|profile| profile.name.clone().into()),
                    cx,
                ));
            }
            _ => about = about.child(info_row("Path", Some(port.path.clone().into()), cx)),
        }
        if let Some(usb) = port.usb() {
            about = about
                .child(info_row("Product", text(&usb.product), cx))
                .child(info_row("Manufacturer", text(&usb.manufacturer), cx))
                .child(info_row("Chip family", port.chip_family().map(|chip| chip.to_owned().into()), cx))
                .child(info_row("VID:PID", port.usb_id().map(Into::into), cx))
                .child(info_row("Serial number", text(&usb.serial_number), cx))
                .child(info_row("USB interface", usb.interface.map(|interface| interface.to_string().into()), cx))
                .child(info_row("USB socket", text(&usb.location), cx));
        }
        about = about.child(info_row("Identifier", Some(port.identity().into()), cx));
        form().child(own).child(about)
    }

    /// Profiles to start from, and to save these settings as.
    fn profiles(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let store = self.workspace.read(cx).store().clone();
        let this = cx.weak_entity();
        button("profiles", "Profiles").pl(px(10.)).pr(px(8.)).dropdown_caret(true).dropdown_menu(move |menu, _, _| {
            let (profiles, default) = (store.profiles(), store.default_profile());
            let menu = if profiles.is_empty() { menu.label("No profiles yet") } else { menu };
            let menu = profiles.into_iter().fold(menu, |menu, profile| {
                let this = this.clone();
                let name =
                    if Some(profile.id) == default { format!("{} (default)", profile.name) } else { profile.name };
                menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.load(profile.settings.clone(), window, cx));
                }))
            });
            let this = this.clone();
            menu.separator()
                .item(PopupMenuItem::new("Save These Settings as a Profile…").on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.save_profile(window, cx));
                }))
                .menu("Manage Profiles…", Box::new(OpenSettings))
        })
    }

    fn save_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (workspace, settings) = (self.workspace.clone(), self.draft.clone());
        let question = Question {
            title: "Save Profile".into(),
            placeholder: "Name".into(),
            confirm: "Save".into(),
            explanation: Some("A profile of the same name is replaced.".into()),
            ..Question::default()
        };
        let save = move |name: &str, _: &mut Window, cx: &mut gpui_kit::App| {
            workspace.update(cx, |workspace, cx| {
                cx.notify();
                let saved = workspace.store().save_profile(name, settings.clone());
                saved.map(drop).map_err(|error| SharedString::from(error.to_string()))
            })
        };
        window.defer(cx, move |window, cx| ask_for_text(question, save, window, cx));
    }
}

fn rate(text: &str) -> Option<u32> {
    text.trim().parse().ok().filter(|rate| *rate > 0)
}

/// What a device's settings are kept under, which decides when they are found again.
fn identity_note(port: &Port) -> &'static str {
    match port.usb() {
        _ if port.is_bluetooth_le() => "Settings are remembered under the device's Bluetooth identifier.",
        None => "Settings are remembered under the port's path.",
        Some(usb) if usb.serial_number.is_some() && !usb.serial_is_shared => {
            "Settings are remembered under the device's serial number, so they follow it to any USB socket."
        }
        Some(usb) if usb.serial_is_shared => {
            "Another device with the same serial number is connected, so settings are remembered under the USB socket."
        }
        Some(_) => {
            "This device has no serial number, so settings are remembered under the USB socket. In another one it is a \
             new device."
        }
    }
}

impl Sheet for SessionSettingsSheet {
    fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        // A rate that is no number leaves the field open to be corrected.
        if let Some(typed) = &self.custom_rate
            && rate(&typed.read(cx).value()).is_none()
        {
            self.tab = Tab::Connection;
            cx.notify();
            return false;
        }
        let (draft, name, automatic) = (self.draft.clone(), self.name.read(cx).value(), self.automatic);
        let identity = self.session.read(cx).identity().to_owned();
        self.session.update(cx, |session, cx| {
            if *session.settings() != draft {
                session.update_settings(draft);
            }
            cx.notify();
        });
        self.workspace.update(cx, |workspace, cx| {
            if workspace.friendly_name(&identity).unwrap_or_default() != name.trim() {
                workspace.rename(&identity, &name, cx);
            }
            workspace.set_connects_automatically(&identity, automatic, cx);
        });
        true
    }
}

impl Render for SessionSettingsSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (name, port) = {
            let session = self.session.read(cx);
            (session.name(), session.port().clone())
        };
        let connection = if port.is_bluetooth_le() { "Bluetooth" } else { "Line" };
        let tabs =
            [(Tab::Connection, connection.into()), (Tab::Terminal, "Terminal".into()), (Tab::Device, "Device".into())];
        let body = match self.tab {
            Tab::Connection if port.is_bluetooth_le() => self.bluetooth(&port, cx),
            Tab::Connection => self.line(window, cx),
            Tab::Terminal => self.terminal(cx),
            Tab::Device => self.device(&port, window, cx),
        };
        v_flex()
            .h(sheet_height(px(560.), window))
            .child(SheetHeader::new("Session Settings").subtitle(name).child(
                Segmented::new("settings-tab", tabs, self.tab).label("Settings of").on_change(cx.listener(
                    |this, tab, _, cx| {
                        this.tab = *tab;
                        cx.notify();
                    },
                )),
            ))
            // A pane of its own for each tab, so that each starts at its top.
            .child(
                div().flex_1().min_h_0().child(
                    div().id(("settings-body", self.tab as usize)).size_full().overflow_y_scrollbar().child(body),
                ),
            )
            .child(
                SheetFooter::new()
                    .leading(h_flex().gap(px(8.)).child(self.profiles(cx)).child(
                        button("restore-defaults", "Restore Defaults").on_click(cx.listener(|this, _, window, cx| {
                            this.load(SessionSettings::default(), window, cx);
                        })),
                    ))
                    .child(button("cancel", "Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(primary_button("apply", "Apply").on_click(confirm_sheet(cx))),
            )
    }
}
