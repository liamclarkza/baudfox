use gpui_kit::component::{WindowExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement,
    Pixels, Render, RenderOnce, SharedString, Styled as _, Window, div, px,
};

use super::hairline;
use crate::actions::SHEET_FOOTER_CONTEXT;
use crate::theme::{RADIUS_LG, SHEET_INSET, TEXT_BODY, TEXT_TITLE, palette};

/// Title row of a sheet. Children go at its right end.
#[derive(IntoElement)]
pub struct SheetHeader {
    title: SharedString,
    subtitle: Option<SharedString>,
    trailing: Vec<AnyElement>,
}

impl SheetHeader {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self { title: title.into(), subtitle: None, trailing: Vec::new() }
    }

    /// What the sheet is about, beside the title: the name of the device.
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }
}

impl ParentElement for SheetHeader {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.trailing.extend(elements);
    }
}

impl RenderOnce for SheetHeader {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        h_flex()
            .flex_none()
            .w_full()
            .h(px(56.))
            .px(SHEET_INSET)
            .gap(px(8.))
            .child(div().flex_none().text_size(TEXT_TITLE).font_weight(FontWeight::SEMIBOLD).child(self.title))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(TEXT_BODY)
                    .text_color(palette(cx).muted)
                    .when_some(self.subtitle, |text, subtitle| text.child(subtitle)),
            )
            .children(self.trailing)
    }
}

/// Row of buttons at the bottom of a sheet, under a hairline. Children go at its right end, the main button last.
#[derive(IntoElement, Default)]
pub struct SheetFooter {
    leading: Vec<AnyElement>,
    trailing: Vec<AnyElement>,
}

impl SheetFooter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds to the left end.
    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading.push(element.into_any_element());
        self
    }
}

impl ParentElement for SheetFooter {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.trailing.extend(elements);
    }
}

impl RenderOnce for SheetFooter {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        div().key_context(SHEET_FOOTER_CONTEXT).flex_none().w_full().child(hairline(cx)).child(
            h_flex()
                .h(px(60.))
                .px(SHEET_INSET)
                .gap(px(8.))
                .children(self.leading)
                .child(div().flex_1())
                .children(self.trailing),
        )
    }
}

/// A view shown with [`open_sheet`]. It draws its own [`SheetHeader`] and [`SheetFooter`].
pub trait Sheet: Render {
    /// Carries out the sheet's main button. Returns whether the sheet is done with and closes.
    ///
    /// Enter calls this from anywhere in the sheet, whatever state the button is in. Where the button is disabled, or
    /// what was entered will not do, do nothing but say what is wrong, and return false.
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool;
}

/// What the main button of a sheet is given with `.on_click`, so that it does what Enter does.
pub fn confirm_sheet<S: Sheet>(cx: &Context<S>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(|sheet, _, window, cx| {
        if sheet.confirm(window, cx) {
            window.close_dialog(cx);
        }
    })
}

/// The height for a sheet that would like to be `wanted` tall: less in a low window, so that its buttons are always
/// there. What is between its header and its footer has to scroll.
pub fn sheet_height(wanted: Pixels, window: &Window) -> Pixels {
    /// What gpui-kit keeps clear around a dialog, and the dialog's own edge.
    const AROUND: Pixels = px(17.);
    wanted.min(window.viewport_size().height - AROUND * 2.)
}

/// Opens `sheet` over the window, `width` wide and as tall as it makes itself.
///
/// Enter carries out its main button: see [`Sheet::confirm`]. On Windows and Linux, where Enter presses the button that
/// has the keyboard, one in the [`SheetFooter`] comes first. Esc closes the sheet, and so does
/// `window.close_dialog(cx)`, which gives the keyboard back to whatever had it. A click beside it does not, as that
/// would lose what was entered.
pub fn open_sheet<S: Sheet>(sheet: &Entity<S>, width: impl Into<Pixels>, window: &mut Window, cx: &mut App) {
    let (sheet, width) = (sheet.clone(), width.into());
    window.open_dialog(cx, move |dialog, _, cx| {
        let confirmed = sheet.clone();
        dialog
            .width(width)
            .centered()
            .p_0()
            .gap_0()
            .rounded(RADIUS_LG)
            .border_color(palette(cx).rule1)
            .close_button(false)
            .overlay_closable(false)
            .on_ok(move |_, window, cx| confirmed.update(cx, |sheet, cx| sheet.confirm(window, cx)))
            .child(sheet.clone())
    });
}
