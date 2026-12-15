//! The list of ports at the side of the window.

use baudfox_core::ports::PortKind;
use baudfox_session::{Entry, Group, GroupKind, State};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, ElementId, Entity, EventEmitter, FontWeight, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, RenderOnce, Role, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Window, div, px,
};

use crate::actions::{BluetoothDevices, RescanPorts, ToggleSidebar};
use crate::icons::Symbol;
use crate::status_bar::tone;
use crate::theme::{RADIUS_SM, ROW_INSET, SIDEBAR_INSET, TEXT_BODY, TEXT_CAPTION, TEXT_LABEL, palette};
use crate::title_bar::{self, Chrome, WindowCorners, round_corners};
use crate::widgets::{OnPress, StatusDot, Tone, command, field, icon_button, icon_column, row_button};
use crate::workspace::Workspace;

/// The ports by kind, with a filter over them.
pub struct Sidebar {
    chrome: Chrome,
    workspace: Entity<Workspace>,
    filter: Entity<InputState>,
    scroll: ScrollHandle,
    /// The selection that was last scrolled to.
    shown: Option<String>,
    _follow: Vec<Subscription>,
}

/// What a row's menu asks of the window.
#[derive(Clone, Debug, PartialEq)]
pub enum SidebarEvent {
    Rename(String),
    Forget(String),
    /// The filter was left with Escape.
    Left,
}

impl EventEmitter<SidebarEvent> for Sidebar {}

impl Sidebar {
    pub fn new(chrome: Chrome, workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter ports"));
        let follow = vec![
            cx.observe(&workspace, |_, _, cx| cx.notify()),
            cx.subscribe(&filter, |this, filter, event, cx| {
                if let InputEvent::Change = event {
                    let text = filter.read(cx).value().to_string();
                    this.workspace.update(cx, |workspace, cx| workspace.set_filter(text, cx));
                }
            }),
        ];
        Self { chrome, workspace, filter, scroll: ScrollHandle::new(), shown: None, _follow: follow }
    }

    /// A hidden sidebar filters nothing.
    pub fn clear_filter(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |filter, cx| filter.set_value("", window, cx));
        self.workspace.update(cx, |workspace, cx| workspace.set_filter(String::new(), cx));
    }

    fn row(&self, entry: &Entry, kind: GroupKind, cx: &Context<Self>) -> impl IntoElement + use<> {
        let workspace = self.workspace.read(cx);
        let port = &entry.port;
        let symbol = match &port.kind {
            PortKind::BluetoothLe { .. } | PortKind::BluetoothClassic => Symbol::Bluetooth,
            PortKind::Usb(_) => Symbol::Usb,
            PortKind::Other => Symbol::Port,
        };
        let session = workspace.existing_session(&entry.identity);
        let (state, logging) = session.map_or((State::Closed, false), |session| {
            let session = session.read(cx);
            (session.state().clone(), session.log_file().is_some())
        });
        let mut tooltip = port.path.clone();
        for more in port.chip_family().map(str::to_owned).into_iter().chain(describe(&state)) {
            tooltip.push('\n');
            tooltip.push_str(&more);
        }
        let mut row = PortRow::new(SharedString::from(entry.identity.clone()), symbol, workspace.row_name(entry, kind))
            .detail(workspace.row_detail(entry, kind))
            .selected(workspace.selection() == Some(&entry.identity))
            .present(entry.present)
            .logging(logging)
            .tooltip(tooltip);
        if state != State::Closed {
            row = row.status(tone(&state));
        }
        let (this, identity) = (self.workspace.clone(), entry.identity.clone());
        let row = row.on_press(move |_, _, cx| this.update(cx, |workspace, cx| workspace.select(&identity, cx)));
        let menu = RowMenu {
            entry: entry.clone(),
            action: match state {
                State::Open => "Disconnect",
                State::Connecting | State::Waiting => "Stop",
                State::Closed | State::Failed(_) => "Connect",
            },
            active: state.is_active(),
            has_session: session.is_some(),
            automatic: workspace
                .offers_connecting_automatically(port)
                .then(|| workspace.connects_automatically(&entry.identity)),
            workspace: self.workspace.clone(),
            sidebar: cx.weak_entity(),
        };
        let id = SharedString::from(format!("menu-{}", entry.identity));
        div().id(id).child(row).context_menu(move |shown, _, _| menu.build(shown))
    }

    /// Scrolls to the selected row when the selection has changed, as by the keyboard.
    fn follow_selection(&mut self, groups: &[Group], cx: &App) {
        let selection = self.workspace.read(cx).selection().map(str::to_owned);
        if selection == self.shown {
            return;
        }
        // Headings are children of the list as well.
        let mut place = 0;
        for group in groups {
            place += 1;
            for entry in &group.entries {
                if Some(&entry.identity) == selection.as_ref() {
                    self.scroll.scroll_to_item(place);
                }
                place += 1;
            }
        }
        self.shown = selection;
    }
}

/// A state in words, unless there is nothing to say.
fn describe(state: &State) -> Option<String> {
    Some(match state {
        State::Closed => return None,
        State::Connecting => "Connecting…".into(),
        State::Open => "Connected".into(),
        State::Waiting => "Waiting for the device to return…".into(),
        State::Failed(reason) => reason.clone(),
    })
}

/// What can be done with a port, by a right click on it.
struct RowMenu {
    entry: Entry,
    /// What connecting or ending it is called now.
    action: &'static str,
    active: bool,
    has_session: bool,
    /// Whether it connects when plugged in, if that is offered.
    automatic: Option<bool>,
    workspace: Entity<Workspace>,
    sidebar: gpui_kit::WeakEntity<Sidebar>,
}

impl RowMenu {
    fn build(&self, menu: PopupMenu) -> PopupMenu {
        let item = |name: &'static str, act: fn(&mut Workspace, &str, &mut Context<Workspace>)| {
            let (workspace, identity) = (self.workspace.clone(), self.entry.identity.clone());
            PopupMenuItem::new(name)
                .on_click(move |_, _, cx| workspace.update(cx, |workspace, cx| act(workspace, &identity, cx)))
        };
        let ask = |name: &'static str, event: SidebarEvent| {
            let sidebar = self.sidebar.clone();
            PopupMenuItem::new(name).on_click(move |_, _, cx| {
                let _ = sidebar.update(cx, |_, cx| cx.emit(event.clone()));
            })
        };
        let mut menu = menu;
        if self.entry.present || self.active {
            menu = menu.item(item(self.action, |workspace, identity, cx| {
                workspace.select(identity, cx);
                if let Some(session) = workspace.selected_session().cloned() {
                    session.update(cx, |session, cx| {
                        session.toggle_connection();
                        cx.notify();
                    });
                }
            }));
        }
        if self.has_session && !self.entry.present {
            menu = menu.item(item("Remove from Sidebar", Workspace::close_session));
        }
        menu = menu.separator().item(ask("Rename…", SidebarEvent::Rename(self.entry.identity.clone())));
        if let Some(on) = self.automatic {
            menu = menu.item(
                item("Connect Automatically When Plugged In", |workspace, identity, cx| {
                    let on = workspace.connects_automatically(identity);
                    workspace.set_connects_automatically(identity, !on, cx);
                })
                .checked(on),
            );
        }
        let path = self.entry.port.path.clone();
        menu.separator()
            .item(
                PopupMenuItem::new("Copy Device Path")
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone()))),
            )
            .item(ask("Forget This Device…", SidebarEvent::Forget(self.entry.identity.clone())).danger())
    }
}

impl Render for Sidebar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);
        let groups = self.workspace.read(cx).groups(cx);
        self.follow_selection(&groups, cx);
        let header = h_flex()
            .size_full()
            .gap(px(8.))
            .child(div().flex_1().when(self.chrome == Chrome::Drawn, |start| {
                // Over the rows' icons. On macOS the window's buttons are here.
                start.pl(px(8.)).text_size(TEXT_BODY).font_weight(FontWeight::SEMIBOLD).child("Ports")
            }))
            .child(command(icon_button("rescan", Symbol::Refresh, cx), "Rescan Serial Ports", RescanPorts))
            .child(command(icon_button("hide-sidebar", Symbol::Sidebar, cx), "Hide Sidebar", ToggleSidebar));
        let filter: Input = field(&self.filter, window, cx)
            .gap(px(8.))
            .cleanable(true)
            .prefix(icon_column().text_color(palette.muted).child(Symbol::Search.sized(13.)));
        let mut rows = v_flex()
            .id("ports")
            .track_scroll(&self.scroll)
            .size_full()
            .overflow_y_scroll()
            .gap(px(2.))
            .px(SIDEBAR_INSET)
            .pb(px(12.));
        for group in &groups {
            rows = rows.child(group_heading(group.title.clone().into(), group.detail.clone(), cx));
            for entry in &group.entries {
                rows = rows.child(self.row(entry, group.kind, cx));
            }
        }
        let nothing = groups.is_empty().then(|| {
            let filtered = !self.workspace.read(cx).filter().trim().is_empty();
            let (symbol, text) =
                if filtered { (Symbol::Search, "No matching ports") } else { (Symbol::NoPorts, "No serial ports") };
            v_flex()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .gap(px(6.))
                .text_size(TEXT_LABEL)
                .text_color(palette.muted)
                .child(symbol.sized(18.))
                .child(text)
        });
        let add = command(
            row_button("add-bluetooth", Symbol::Bluetooth, "Add Bluetooth LE Device…", cx),
            "Scan for Bluetooth LE UART devices",
            BluetoothDevices,
        );
        round_corners(v_flex(), WindowCorners { bottom_left: true, ..Default::default() }, window, cx)
            .id("sidebar")
            .test_support()
            .size_full()
            .bg(palette.bg1)
            .child(title_bar::top_bar("sidebar-bar", self.chrome, true, SIDEBAR_INSET, header, window))
            .child(
                div()
                    .flex_none()
                    .px(SIDEBAR_INSET)
                    .pb(px(8.))
                    .on_action(cx.listener(|this, _: &Escape, window, cx| {
                        this.clear_filter(window, cx);
                        cx.emit(SidebarEvent::Left);
                    }))
                    .child(filter),
            )
            .child(div().relative().flex_1().min_h_0().child(rows).vertical_scrollbar(&self.scroll).children(nothing))
            .child(div().flex_none().p(SIDEBAR_INSET).child(add))
    }
}

/// The name of a group of ports, or of a device with several.
fn group_heading(title: SharedString, detail: Option<String>, cx: &App) -> impl IntoElement + use<> {
    let palette = palette(cx);
    v_flex()
        .id(title.clone())
        .test_support()
        .flex_none()
        .px(px(8.))
        .pt(px(10.))
        .pb(px(4.))
        .child(
            div()
                .truncate()
                .text_size(TEXT_LABEL)
                .when(detail.is_some(), |title| title.font_weight(FontWeight::MEDIUM).text_color(palette.fg1))
                .when(detail.is_none(), |title| title.text_color(palette.muted))
                .child(title),
        )
        .children(detail.map(|detail| div().truncate().text_size(TEXT_CAPTION).text_color(palette.faint).child(detail)))
}

/// One port in the sidebar.
#[derive(IntoElement)]
pub struct PortRow {
    id: ElementId,
    symbol: Symbol,
    name: SharedString,
    detail: SharedString,
    selected: bool,
    present: bool,
    logging: bool,
    status: Option<Tone>,
    tooltip: Option<SharedString>,
    on_press: Option<OnPress>,
}

impl PortRow {
    pub fn new(id: impl Into<ElementId>, symbol: Symbol, name: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            symbol,
            name: name.into(),
            detail: SharedString::default(),
            selected: false,
            present: true,
            logging: false,
            status: None,
            tooltip: None,
            on_press: None,
        }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = detail.into();
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// Whether the device is there. One that is not is drawn faded.
    pub fn present(mut self, present: bool) -> Self {
        self.present = present;
        self
    }

    pub fn logging(mut self, logging: bool) -> Self {
        self.logging = logging;
        self
    }

    pub fn tooltip(mut self, text: impl Into<SharedString>) -> Self {
        self.tooltip = Some(text.into());
        self
    }

    /// The dot at the row's end. A port that is simply closed has none.
    pub fn status(mut self, tone: Tone) -> Self {
        self.status = Some(tone);
        self
    }

    pub fn on_press(mut self, handler: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_press = Some(std::rc::Rc::new(handler));
        self
    }
}

impl RenderOnce for PortRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = palette(cx);
        let hover = palette.bg2;
        h_flex()
            .id(self.id)
            .role(Role::Button)
            .aria_label(self.name.clone())
            .aria_selected(self.selected)
            .flex_none()
            .w_full()
            .h(px(40.))
            .gap(px(8.))
            .rounded(RADIUS_SM)
            // The icon is centred in 20 points, which start 8 in: what is seen of it starts some 16 from the sidebar's
            // edge. The far end has the same 16 of clear row, for the text and the dot's halo alike.
            .pl(px(8.))
            .pr(ROW_INSET)
            .when(self.selected, |row| row.bg(palette.bg3))
            .when(!self.selected, |row| row.hover(|row| row.bg(hover)))
            .when(!self.present, |row| row.opacity(0.5))
            .child(
                icon_column()
                    .text_color(if self.selected { palette.fg1 } else { palette.muted })
                    .child(self.symbol.icon()),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(TEXT_BODY)
                            .line_height(px(17.))
                            .when(self.selected, |name| name.font_weight(FontWeight::MEDIUM))
                            .child(self.name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(TEXT_CAPTION)
                            .line_height(px(14.))
                            .text_color(palette.muted)
                            .child(self.detail),
                    ),
            )
            .when(self.logging, |row| row.child(Symbol::StartLog.sized(12.).text_color(palette.warn)))
            .children(self.status.map(StatusDot))
            .when_some(self.tooltip, |row, text| {
                row.tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
            })
            .when_some(self.on_press, |row, on_press| {
                row.on_click(move |event, window, cx| on_press(event, window, cx))
            })
            .test_support()
    }
}
