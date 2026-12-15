use gpui_kit::base::SelectableText;
use gpui_kit::component::input::InputState;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Div, Entity, FontWeight, IntoElement, ParentElement, Pixels, RenderOnce, SharedString,
    Styled as _, Window, div, px,
};

use super::{card, field, hairline};
use crate::theme::{RADIUS_SM, SHEET_INSET, TEXT_BODY, TEXT_CAPTION, TEXT_LABEL, mono, palette};

/// The sections of a sheet or a settings pane, one under the other. Put it in an `.overflow_y_scrollbar()` area.
pub fn form() -> Div {
    v_flex().w_full().gap(px(18.)).px(SHEET_INSET).pb(SHEET_INSET)
}

/// A titled group of rows on a card, with hairlines between them.
#[derive(IntoElement, Default)]
pub struct FormSection {
    title: Option<SharedString>,
    footer: Option<SharedString>,
    rows: Vec<AnyElement>,
}

impl FormSection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// Small print under the card.
    pub fn footer(mut self, footer: impl Into<SharedString>) -> Self {
        self.footer = Some(footer.into());
        self
    }
}

/// Each child is one row.
impl ParentElement for FormSection {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.rows.extend(elements);
    }
}

impl RenderOnce for FormSection {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = palette(cx);
        let mut body = card(cx).rounded(RADIUS_SM).flex().flex_col();
        for (index, row) in self.rows.into_iter().enumerate() {
            body = body.when(index > 0, |body| body.child(hairline(cx))).child(row);
        }
        v_flex()
            .w_full()
            .gap(px(8.))
            .when_some(self.title, |section, title| {
                section.child(
                    div()
                        .px(px(2.))
                        .text_size(TEXT_BODY)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.fg1)
                        .child(title),
                )
            })
            .child(body)
            .when_some(self.footer, |section, footer| {
                section.child(
                    div()
                        .px(px(2.))
                        .text_size(TEXT_CAPTION)
                        .line_height(px(15.))
                        .text_color(palette.muted)
                        .child(footer),
                )
            })
    }
}

/// One row of a [`FormSection`]: what it is on the left, its control on the right.
#[derive(IntoElement)]
pub struct FormRow {
    label: SharedString,
    detail: Option<SharedString>,
    control: Vec<AnyElement>,
}

impl FormRow {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self { label: label.into(), detail: None, control: Vec::new() }
    }

    /// Small print under the label.
    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

impl ParentElement for FormRow {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.control.extend(elements);
    }
}

impl RenderOnce for FormRow {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = palette(cx);
        h_flex()
            .w_full()
            .min_h(px(40.))
            .justify_between()
            .gap(px(24.))
            .px(px(12.))
            .py(px(6.))
            .child(
                v_flex()
                    .flex_none()
                    .max_w_3_5()
                    .gap(px(2.))
                    .child(div().text_size(TEXT_BODY).text_color(palette.fg).child(self.label))
                    .when_some(self.detail, |text, detail| {
                        text.child(div().text_size(TEXT_CAPTION).text_color(palette.muted).child(detail))
                    }),
            )
            .child(h_flex().min_w_0().flex_1().justify_end().gap(px(8.)).children(self.control))
    }
}

/// Row with a switch. `id` tells it from the other switches in the window.
pub fn switch_row(
    id: &'static str,
    label: impl Into<SharedString>,
    on: bool,
    handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> FormRow {
    let label = label.into();
    FormRow::new(label.clone()).child(Switch::new(id).small().checked(on).accessibility_label(label).on_change(handler))
}

/// Row with something to read or copy: a path, an identifier. `None` shows a dash.
pub fn info_row(label: &'static str, value: Option<SharedString>, cx: &App) -> FormRow {
    let palette = palette(cx);
    let text = div().min_w_0().font_family(mono(cx)).text_size(TEXT_LABEL);
    FormRow::new(label).child(match value {
        Some(value) => text
            .text_color(palette.fg1)
            .truncate()
            .text_ellipsis_middle()
            .text_right()
            .child(SelectableText::new(label, value)),
        None => text.text_color(palette.faint).child("—"),
    })
}

/// Row with a text field `width` wide. What is typed is in `state`; subscribe to it for changes.
pub fn text_row(
    label: impl Into<SharedString>,
    state: &Entity<InputState>,
    width: impl Into<Pixels>,
    window: &Window,
    cx: &App,
) -> FormRow {
    let label = label.into();
    FormRow::new(label.clone())
        .child(div().flex_none().w(width.into()).child(field(state, window, cx).aria_label(label)))
}
