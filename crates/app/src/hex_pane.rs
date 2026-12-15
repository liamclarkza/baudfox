//! The bytes that went each way, beside the terminal.

use baudfox_core::rx::time_of_day;
use baudfox_core::send::{hex_bytes_per_row, hex_dump, hex_string};
use baudfox_session::{Direction, HexEntry, Session};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    App, ClipboardItem, Context, Entity, FollowMode, FontWeight, InteractiveElement as _, IntoElement, ListAlignment,
    ListState, ParentElement as _, Pixels, Render, RenderOnce, Rgba, Styled as _, Subscription, Window, div, font,
    list, px,
};

use crate::icons::Symbol;
use crate::theme::{Palette, RADIUS_XS, TEXT_BODY, TEXT_CAPTION, mono, palette};
use crate::widgets::{card, hairline, icon_button};

/// From the card's edge to what is in it.
const INSET: Pixels = px(12.);
/// Between entries, and above the first and below the last.
const GAP: Pixels = px(8.);
/// The coloured bar at the start of each entry, with the space after it.
const RAIL: Pixels = px(10.);

pub struct HexPane {
    session: Entity<Session>,
    list: ListState,
    /// The first and last entry in the list, and how many bytes the last had.
    listed: Option<(u64, u64, usize)>,
    bytes_per_row: usize,
    _follow: Subscription,
}

impl HexPane {
    pub fn new(session: Entity<Session>, cx: &mut Context<Self>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        // Newest in view, until the user scrolls away from the end.
        list.set_follow_mode(FollowMode::Tail);
        let follow = cx.observe(&session, |this, _, cx| this.entries_changed(cx));
        let mut this = Self { session, list, listed: None, bytes_per_row: 8, _follow: follow };
        this.entries_changed(cx);
        this
    }

    /// Brings the list in line with the entries, touching only those that are new, gone or longer.
    fn entries_changed(&mut self, cx: &mut Context<Self>) {
        let entries = self.session.read(cx).hex().entries();
        let now = entries.front().zip(entries.back()).map(|(first, last)| (first.id, last.id, last.bytes.len()));
        if now == self.listed {
            return;
        }
        let count = entries.len();
        match (self.listed, now) {
            (Some((first, last, _)), Some((new_first, new_last, _))) if new_first <= last && new_last >= last => {
                let gone = (new_first - first) as usize;
                self.list.splice(0..gone, 0);
                // The last one may have grown.
                let kept = self.list.item_count().saturating_sub(1);
                self.list.splice(kept..self.list.item_count(), count - kept);
            }
            _ => self.list.reset(count),
        }
        self.listed = now;
        cx.notify();
    }

    /// As many bytes in a row as fit, in eights.
    fn fit(&mut self, width: Pixels, window: &Window, cx: &App) {
        let text = window.text_system();
        let id = text.resolve_font(&font(mono(cx)));
        let Ok(letter) = text.advance(id, TEXT_CAPTION, '0') else { return };
        let bytes = hex_bytes_per_row(((width - INSET * 2. - RAIL) / letter.width) as usize);
        if bytes != self.bytes_per_row {
            self.bytes_per_row = bytes;
            self.list.remeasure();
        }
    }
}

fn color(direction: Direction, palette: &Palette) -> Rgba {
    if direction == Direction::Received { palette.received } else { palette.accent }
}

/// "RX" or "TX".
#[derive(IntoElement)]
struct Tag(Direction);

impl RenderOnce for Tag {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = color(self.0, palette(cx));
        div()
            .flex_none()
            .px(px(5.))
            .rounded(px(4.))
            .bg(Rgba { a: 0.14, ..color })
            .text_color(color)
            .font_family(mono(cx))
            .font_weight(FontWeight::BOLD)
            .text_size(px(9.))
            .line_height(px(14.))
            .child(if self.0 == Direction::Received { "RX" } else { "TX" })
    }
}

fn entry(entry: &HexEntry, bytes_per_row: usize, last: bool, cx: &App) -> impl IntoElement + use<> {
    let palette = palette(cx);
    let count = entry.bytes.len();
    let summary = format!("{}  ·  {count} {}", time_of_day(entry.at), if count == 1 { "byte" } else { "bytes" });
    let rows = hex_dump(&entry.bytes, bytes_per_row).into_iter().map(|row| {
        h_flex()
            .gap(px(12.))
            .line_height(px(15.))
            .whitespace_nowrap()
            .child(div().flex_none().text_color(palette.faint).child(row.offset))
            .child(div().flex_none().text_color(palette.fg).child(row.hex))
            .child(div().min_w_0().truncate().text_color(palette.muted).child(row.text))
    });
    let bytes = entry.bytes.clone();
    div()
        .id(("entry", entry.id))
        .w_full()
        .px(INSET)
        .pt(GAP)
        .pb(if last { GAP } else { px(0.) })
        .child(
            h_flex()
                .items_stretch()
                .gap(RAIL - px(2.5))
                .font_family(mono(cx))
                .text_size(TEXT_CAPTION)
                .child(
                    div().flex_none().w(px(2.5)).rounded(px(1.)).bg(Rgba { a: 0.7, ..color(entry.direction, palette) }),
                )
                .child(
                    v_flex()
                        .min_w_0()
                        .flex_1()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .gap(px(6.))
                                .text_size(px(10.))
                                .text_color(palette.muted)
                                .child(Tag(entry.direction))
                                .child(summary),
                        )
                        .children(rows),
                ),
        )
        .context_menu(move |menu, _, _| {
            let (hex, text) = (hex_string(&bytes), String::from_utf8_lossy(&bytes).into_owned());
            let copy = |name: &'static str, text: String| {
                PopupMenuItem::new(name)
                    .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
            };
            menu.item(copy("Copy as Hex", hex)).item(copy("Copy as Text", text))
        })
}

impl Render for HexPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width = self.list.viewport_bounds().size.width;
        if width > px(0.) {
            self.fit(width, window, cx);
        }
        let palette = palette(cx);
        let empty = self.session.read(cx).hex().entries().is_empty();
        let header = h_flex()
            .flex_none()
            .h(px(40.))
            .pl(INSET)
            .pr(px(6.))
            .gap(px(8.))
            .child(div().text_size(TEXT_BODY).font_weight(FontWeight::SEMIBOLD).child("Hex"))
            .child(Tag(Direction::Received))
            .child(Tag(Direction::Sent))
            .child(div().flex_1())
            .child(icon_button("clear-hex", Symbol::Remove, cx).tooltip("Clear Hex View").rounded(RADIUS_XS).on_click(
                cx.listener(|this, _, _, cx| {
                    this.session.update(cx, |session, cx| {
                        session.clear_hex();
                        cx.notify();
                    });
                }),
            ));
        let (session, bytes_per_row) = (self.session.clone(), self.bytes_per_row);
        let entries = list(self.list.clone(), move |index, _, cx| {
            let entries = session.read(cx).hex().entries();
            match entries.get(index) {
                Some(found) => entry(found, bytes_per_row, index + 1 == entries.len(), cx).into_any_element(),
                None => div().into_any_element(),
            }
        });
        let body = div().relative().flex_1().min_h_0();
        card(cx).id("hex-pane").test_support().size_full().flex().flex_col().child(header).child(hairline(cx)).child(
            if empty {
                body.child(
                    h_flex()
                        .size_full()
                        .justify_center()
                        .text_size(TEXT_CAPTION)
                        .text_color(palette.muted)
                        .child("Received and sent bytes appear here"),
                )
            } else {
                body.child(entries.size_full()).vertical_scrollbar(&self.list)
            },
        )
    }
}
