use std::rc::Rc;

use gpui_kit::accesskit::Toggled;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Div, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce, Rgba, Role,
    SharedString, Stateful, StatefulInteractiveElement as _, Styled as _, Window, div, px,
};

use super::{OnPress, button, floating};
use crate::icons::Symbol;
use crate::theme::{Palette, RADIUS_XS, TEXT_CAPTION, TEXT_LABEL, mono, palette};

/// What a colour says. The same four everywhere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tone {
    /// Nothing is going on.
    #[default]
    Quiet,
    /// Connected, or succeeded.
    Good,
    /// Connecting, or waiting.
    Busy,
    /// An error, or a recording.
    Bad,
}

impl Tone {
    pub fn color(self, palette: &Palette) -> Rgba {
        match self {
            Self::Quiet => palette.faint,
            Self::Good => palette.ok,
            Self::Busy => palette.ember,
            Self::Bad => palette.warn,
        }
    }

    /// The same as a tint behind text or around a dot.
    pub fn wash(self, palette: &Palette) -> Rgba {
        match self {
            Self::Quiet => palette.bg3,
            Self::Good => palette.ok_dim,
            Self::Busy => palette.accent_dim,
            Self::Bad => palette.warn_dim,
        }
    }

    /// The same for text, which needs more contrast than a dot.
    pub fn text(self, palette: &Palette) -> Rgba {
        match self {
            Self::Quiet => palette.muted,
            Self::Busy => palette.accent,
            Self::Good | Self::Bad => self.color(palette),
        }
    }
}

/// A dot with a soft halo around it, or without one when nothing is going on.
///
/// It takes 13 points either way. The halo is part of what is seen, so inset the dot as a whole.
#[derive(IntoElement)]
pub struct StatusDot(pub Tone);

impl RenderOnce for StatusDot {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = palette(cx);
        let halo = (self.0 != Tone::Quiet).then(|| self.0.wash(palette));
        dot(13., 7., self.0.color(palette), halo)
    }
}

fn dot(outer: f32, inner: f32, color: Rgba, halo: Option<Rgba>) -> Div {
    h_flex()
        .flex_none()
        .justify_center()
        .size(px(outer))
        .rounded_full()
        .when_some(halo, |dot, halo| dot.bg(halo))
        .child(div().size(px(inner)).rounded_full().bg(color))
}

/// A modem line: its name with a light, green while the line is asserted.
pub fn line_light(name: &'static str, on: bool, cx: &App) -> Div {
    let palette = palette(cx);
    let (color, halo) = if on { (palette.ok, Some(palette.ok_dim)) } else { (Rgba { a: 0.35, ..palette.faint }, None) };
    h_flex().flex_none().gap(px(3.)).child(dot(11., 6., color, halo)).child(
        div()
            .font_family(mono(cx))
            .font_weight(FontWeight::MEDIUM)
            .text_size(px(10.))
            .text_color(if on { palette.fg1 } else { palette.muted })
            .child(name),
    )
}

/// A [`line_light`] for a line that we set, DTR or RTS. Add `.on_click`.
pub fn line_switch(name: &'static str, on: bool, cx: &App) -> Stateful<Div> {
    let palette = palette(cx);
    line_light(name, on, cx)
        .id(name)
        .role(Role::Switch)
        .aria_label(name)
        .aria_toggled(if on { Toggled::True } else { Toggled::False })
        .h(px(20.))
        // The light's halo, lit or not, brings its side to the same 7 points.
        .pl(px(4.))
        .pr(px(7.))
        .rounded(RADIUS_XS)
        .bg(palette.bg2)
        .hover(|style| style.bg(palette.bg3))
}

/// Small rounded label.
#[derive(IntoElement)]
pub struct Pill {
    text: SharedString,
    tone: Tone,
    mono: bool,
}

impl Pill {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), tone: Tone::Quiet, mono: false }
    }

    pub fn tone(mut self, tone: Tone) -> Self {
        self.tone = tone;
        self
    }

    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }
}

impl RenderOnce for Pill {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = palette(cx);
        div()
            .flex_none()
            .px(px(8.))
            .py(px(2.))
            .rounded_full()
            .bg(self.tone.wash(palette))
            .text_color(self.tone.text(palette))
            .text_size(TEXT_CAPTION)
            .font_weight(FontWeight::MEDIUM)
            .when(self.mono, |pill| pill.font_family(mono(cx)))
            .child(self.text)
    }
}

/// A message over the terminal about the state of the connection, with a button to act on it.
///
/// Put it in an absolutely positioned layer over the content; it is as wide as its text needs.
#[derive(IntoElement)]
pub struct Banner {
    text: SharedString,
    tone: Tone,
    action: Option<(SharedString, OnPress)>,
}

impl Banner {
    /// Something went wrong: a warning sign.
    pub fn error(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), tone: Tone::Bad, action: None }
    }

    /// Something is going on: a spinner.
    pub fn busy(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), tone: Tone::Busy, action: None }
    }

    pub fn action(
        mut self,
        label: impl Into<SharedString>,
        handler: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.action = Some((label.into(), Rc::new(handler)));
        self
    }
}

impl RenderOnce for Banner {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let color = self.tone.color(palette(cx));
        let sign: AnyElement = if self.tone == Tone::Busy {
            Spinner::new().color(color.into()).with_size(px(15.)).into_any_element()
        } else {
            Symbol::Warning.icon().text_color(color).into_any_element()
        };
        floating(cx)
            .flex()
            .items_center()
            .max_w_full()
            .min_h(px(40.))
            .gap(px(10.))
            .py(px(5.))
            .pl(px(13.))
            // With the card's own edge, the button is 6 points from the end as from the top and bottom.
            .pr(px(if self.action.is_some() { 5. } else { 13. }))
            .text_size(TEXT_LABEL)
            .child(sign)
            .child(div().min_w_0().text_color(palette(cx).fg1).line_clamp(2).child(self.text))
            .when_some(self.action, |banner, (label, handler)| {
                banner
                    .child(button("banner-action", label).on_click(move |event, window, cx| handler(event, window, cx)))
            })
    }
}

/// A line of small text with a sign before it, under a control or in a sheet's footer.
pub fn note(text: impl Into<SharedString>, tone: Tone, cx: &App) -> Div {
    let symbol = if tone == Tone::Bad { Symbol::Warning } else { Symbol::Info };
    let color = tone.text(palette(cx));
    h_flex()
        .gap(px(5.))
        .text_size(TEXT_CAPTION)
        .text_color(color)
        .child(symbol.sized(12.).text_color(color))
        .child(div().min_w_0().child(text.into()))
}
