//! Looks for Bluetooth LE devices, and connects to one.

use baudfox_core::ble::{self, Discovery, ScanState, ScanUpdate, Scanner};
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, SharedString,
    StatefulInteractiveElement as _, Styled as _, Task, Window, div, px,
};

use crate::icons::Symbol;
use crate::theme::{RADIUS_SM, RADIUS_XS, SHEET_INSET, TEXT_BODY, TEXT_CAPTION, TEXT_LABEL, mono, palette};
use crate::widgets::{
    Picker, Pill, Sheet, SheetFooter, SheetHeader, Tone, button, card, confirm_sheet, disable, empty_note,
    primary_button, sheet_height,
};
use crate::workspace::Workspace;

pub struct BleSheet {
    workspace: Entity<Workspace>,
    state: ScanState,
    devices: Vec<Discovery>,
    selected: Option<String>,
    /// The place of the service to use among those that Baudfox knows, or `None` to find out.
    service: Option<usize>,
    show_unnamed: bool,
    /// Ends when it is dropped with the sheet.
    _scanner: Option<Scanner>,
    _listening: Task<()>,
}

impl BleSheet {
    /// Starts looking for devices. On macOS this asks for permission the first time.
    pub fn new(workspace: Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        let (send, mut updates) = unbounded();
        let scanner = Scanner::start(move |update| {
            let _ = send.unbounded_send(update);
        });
        let mut this = Self::showing(workspace, ScanUpdate { state: ScanState::Starting, discoveries: Vec::new() });
        this._scanner = Some(scanner);
        this._listening = cx.spawn(async move |this, cx| {
            while let Some(ScanUpdate { state, discoveries }) = updates.next().await {
                let updated = this.update(cx, |this, cx| {
                    (this.state, this.devices) = (state, discoveries);
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        });
        this
    }

    /// A sheet with what is given and no scan, for pictures and tests.
    pub fn showing(workspace: Entity<Workspace>, found: ScanUpdate) -> Self {
        Self {
            workspace,
            state: found.state,
            devices: found.discoveries,
            selected: None,
            service: None,
            show_unnamed: false,
            _scanner: None,
            _listening: Task::ready(()),
        }
    }

    /// By name, so that rows stay where they are while signals change, and those without one last.
    fn listed(&self) -> Vec<&Discovery> {
        let mut listed: Vec<_> = self
            .devices
            .iter()
            .filter(|device| self.show_unnamed || !device.name.is_empty() || device.profile.is_some())
            .collect();
        listed.sort_by_key(|device| (device.name.is_empty(), device.name.to_lowercase(), device.id.clone()));
        listed
    }

    fn status(&self, listed: &[&Discovery]) -> String {
        if self.state != ScanState::Scanning {
            return self.state.to_string();
        }
        let uarts = listed.iter().filter(|device| device.profile.is_some()).count();
        let devices = if listed.len() == 1 { "device" } else { "devices" };
        format!("{} {devices}, {uarts} with a UART service", listed.len())
    }

    fn row(&self, device: &Discovery, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = palette(cx);
        let selected = self.selected.as_deref() == Some(&device.id);
        let hover = palette.bg2;
        let id = device.id.clone();
        let name: SharedString =
            if device.name.is_empty() { "Unnamed device".into() } else { device.name.clone().into() };
        h_flex()
            .id(SharedString::from(device.id.clone()))
            .test_support()
            .role(Role::Button)
            .aria_label(name.clone())
            .aria_selected(selected)
            .w_full()
            .px(px(10.))
            .py(px(6.))
            .gap(px(10.))
            .rounded(RADIUS_XS)
            .when(selected, |row| row.bg(palette.bg3))
            .when(!selected, |row| row.hover(|row| row.bg(hover)))
            .on_click(cx.listener(move |this, event: &gpui_kit::ClickEvent, window, cx| {
                this.selected = Some(id.clone());
                cx.notify();
                if event.click_count() == 2 && this.confirm(window, cx) {
                    window.close_dialog(cx);
                }
            }))
            .child(signal(device.rssi, cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(TEXT_BODY)
                            .when(device.name.is_empty(), |name| name.text_color(palette.muted))
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(mono(cx))
                            .text_size(px(10.))
                            .text_color(palette.faint)
                            .child(device.id.clone()),
                    ),
            )
            .children(device.profile.as_ref().map(|profile| Pill::new(profile.name.clone()).tone(Tone::Busy)))
            .child(
                div()
                    .flex_none()
                    .w(px(56.))
                    .text_right()
                    .text_size(TEXT_CAPTION)
                    .text_color(palette.muted)
                    .children(device.rssi.map(|rssi| format!("{rssi} dBm"))),
            )
    }
}

/// Four bars, as many lit as the signal is strong.
fn signal(rssi: Option<i16>, cx: &App) -> impl IntoElement + use<> {
    let palette = palette(cx);
    let level = match rssi {
        Some(-60..) => 4,
        Some(-70..) => 3,
        Some(-80..) => 2,
        Some(-90..) => 1,
        _ => 0,
    };
    h_flex().flex_none().items_end().justify_center().w(px(20.)).gap(px(2.)).children((0..4_u8).map(|bar| {
        div().w(px(3.)).h(px(4. + f32::from(bar) * 3.)).rounded(px(1.)).bg(if bar < level {
            palette.fg1
        } else {
            palette.rule1
        })
    }))
}

impl Sheet for BleSheet {
    fn confirm(&mut self, _: &mut Window, cx: &mut Context<Self>) -> bool {
        let chosen = self.selected.as_ref().and_then(|id| self.devices.iter().find(|device| device.id == *id));
        let Some(device) = chosen.cloned() else { return false };
        let profile = match self.service {
            Some(service) => ble::built_in().into_iter().nth(service),
            None => device.profile,
        };
        self.workspace.update(cx, |workspace, cx| workspace.open_ble(&device.id, &device.name, profile, cx));
        true
    }
}

impl Render for BleSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);
        let listed = self.listed();
        let status = self.status(&listed);
        let scanning = matches!(self.state, ScanState::Scanning | ScanState::Starting);
        let rows: Vec<_> = listed.iter().map(|device| self.row(device, cx).into_any_element()).collect();
        let empty = rows.is_empty();
        let services = std::iter::once((None, SharedString::from("Auto-detect")))
            .chain(ble::built_in().into_iter().enumerate().map(|(place, profile)| (Some(place), profile.name.into())));
        let list = card(cx).relative().flex_1().min_h_0().rounded(RADIUS_SM).child(if empty {
            let (title, detail) = if scanning {
                (
                    "No devices found yet",
                    "The device has to be advertising, and not connected to a phone or computer.".into(),
                )
            } else {
                ("Bluetooth cannot be used", self.state.to_string())
            };
            h_flex()
                .size_full()
                .justify_center()
                .child(
                    v_flex()
                        .items_center()
                        .gap(px(10.))
                        .child(Symbol::Bluetooth.sized(26.).text_color(palette.faint))
                        .child(empty_note(title, detail, cx)),
                )
                .into_any_element()
        } else {
            div()
                .size_full()
                .overflow_y_scrollbar()
                .child(v_flex().p(px(5.)).gap(px(2.)).children(rows))
                .into_any_element()
        });
        v_flex()
            .h(sheet_height(px(520.), window))
            .child(
                SheetHeader::new("Bluetooth LE Devices")
                    .subtitle(status)
                    .when(scanning, |header| {
                        header.child(Spinner::new().with_size(px(14.)).color(palette.ember.into()))
                    })
                    .child(div().text_size(TEXT_LABEL).text_color(palette.muted).child("Show unnamed"))
                    .child(
                        Switch::new("show-unnamed")
                            .small()
                            .checked(self.show_unnamed)
                            .accessibility_label("Show unnamed devices")
                            .on_change(cx.listener(|this, on, _, cx| {
                                this.show_unnamed = *on;
                                cx.notify();
                            })),
                    ),
            )
            .child(div().flex().flex_1().min_h_0().px(SHEET_INSET).pb(SHEET_INSET).child(list))
            .child(
                SheetFooter::new()
                    .leading(div().text_size(TEXT_LABEL).text_color(palette.muted).child("UART service"))
                    .leading(Picker::new("service", services, self.service).on_change(cx.listener(
                        |this, service, _, cx| {
                            this.service = *service;
                            cx.notify();
                        },
                    )))
                    .child(button("cancel", "Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(
                        disable(primary_button("connect-ble", "Connect"), self.selected.is_none(), cx)
                            .on_click(confirm_sheet(cx)),
                    ),
            )
    }
}
