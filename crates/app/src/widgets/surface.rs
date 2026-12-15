use gpui_kit::component::input::{Input, InputState};
use gpui_kit::{
    App, BoxShadow, Div, Entity, Focusable as _, ParentElement as _, Pixels, Styled, Window, div, hsla, px,
};

use crate::theme::{CONTROL, CONTROL_LARGE, RADIUS_MD, RADIUS_SM, TEXT_BODY, TEXT_LABEL, palette};
use gpui_kit::component::ActiveTheme as _;

fn shadow(y: f32, blur: f32, alpha: f32) -> BoxShadow {
    BoxShadow::new(px(0.), px(y), hsla(0., 0., 0., alpha)).blur_radius(px(blur))
}

/// A raised card: surface, hairline edge, soft shadow. Corners are [`RADIUS_MD`] unless changed with `.rounded`.
///
/// gpui does not clip children to round corners, so whatever fills the card to its edge has to be rounded itself.
pub fn card(cx: &App) -> Div {
    let palette = palette(cx);
    let shadows = if cx.theme().is_dark() {
        vec![shadow(1., 1., 0.25)]
    } else {
        vec![shadow(1., 1., 0.03), shadow(2., 4., 0.025)]
    };
    div().bg(palette.bg1).border_1().border_color(palette.rule).rounded(RADIUS_MD).shadow(shadows)
}

/// A panel floating over the content, such as a banner.
pub fn floating(cx: &App) -> Div {
    let palette = palette(cx);
    let shadows = if cx.theme().is_dark() {
        vec![shadow(6., 12., 0.35)]
    } else {
        vec![shadow(6., 12., 0.10), shadow(2., 3., 0.04)]
    };
    div().bg(palette.bg1).border_1().border_color(palette.rule).rounded(RADIUS_MD).shadow(shadows)
}

pub(super) fn segment_shadow(cx: &App) -> Vec<BoxShadow> {
    if cx.theme().is_dark() { Vec::new() } else { vec![shadow(1., 1., 0.10)] }
}

/// A horizontal hairline, as wide as what it is in.
pub fn hairline(cx: &App) -> Div {
    div().flex_none().w_full().h(px(1.)).bg(palette(cx).rule)
}

/// A vertical hairline between groups in a bar, 16 points tall in the top bar and 12 in the status bar.
pub fn bar_divider(height: impl Into<Pixels>, cx: &App) -> Div {
    div().flex_none().w(px(1.)).h(height.into()).bg(palette(cx).rule1)
}

/// A field in a grey well, like the sidebar's filter. It is as wide as what it is in.
///
/// It is an [`Input`]: give it `.prefix`, `.cleanable`, or `.font_family(mono(cx))`. Subscribe to `state` for changes.
pub fn field(state: &Entity<InputState>, window: &Window, cx: &App) -> Input {
    let palette = palette(cx);
    let focused = state.focus_handle(cx).is_focused(window);
    let input = Input::new(state)
        .focus_bordered(false)
        // With the border, 8 points from the edge.
        .px(px(7.))
        .rounded(RADIUS_SM)
        .text_size(TEXT_LABEL)
        .bg(palette.bg2)
        .border_color(if focused { palette.rule1 } else { gpui_kit::transparent_black().into() });
    // Input's own `h` is for text of several lines.
    Styled::h(input, CONTROL)
}

/// A [`field`] 36 points tall, for the one a sheet is there for.
pub fn large_field(state: &Entity<InputState>, window: &Window, cx: &App) -> Input {
    Styled::h(field(state, window, cx), CONTROL_LARGE).text_size(TEXT_BODY)
}

/// Text that is the only thing in an empty area, with a title over it: no ports, nothing connected.
pub fn empty_note(
    title: impl Into<gpui_kit::SharedString>,
    detail: impl Into<gpui_kit::SharedString>,
    cx: &App,
) -> Div {
    let palette = palette(cx);
    gpui_kit::component::v_flex()
        .items_center()
        .gap(px(8.))
        .max_w(px(340.))
        .text_center()
        .child(
            div().text_size(crate::theme::TEXT_TITLE).font_weight(gpui_kit::FontWeight::SEMIBOLD).child(title.into()),
        )
        .child(div().text_size(TEXT_BODY).text_color(palette.muted).child(detail.into()))
}
