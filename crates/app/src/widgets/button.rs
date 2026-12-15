use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants as _, Toggle, ToggleGroup};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Div, ElementId, FontWeight, IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window,
    div, px,
};

use super::{OnChange, surface};
use crate::icons::Symbol;
use crate::theme::{CONTROL, CONTROL_LARGE, RADIUS_SM, RADIUS_XS, TEXT_BODY, TEXT_LABEL, palette};

/// Square button with a muted icon that gets a grey wash under the pointer.
///
/// Give it a `.tooltip`, which is also its spoken name. `.dropdown_menu(..)` makes it open a menu.
pub fn icon_button(id: impl Into<ElementId>, symbol: Symbol, cx: &App) -> Button {
    bare(Button::new(id), cx).icon(symbol.icon()).size(CONTROL).rounded(RADIUS_SM)
}

/// An [`icon_button`] for something that is on or off, drawn pressed while it is on.
pub fn icon_toggle(id: impl Into<ElementId>, symbol: Symbol, on: bool, cx: &App) -> Button {
    icon_button(id, symbol, cx).toggled(on).selected(on).when(on, |button| button.text_color(palette(cx).fg))
}

/// An [`icon_button`] whose icon is in the colour of a warning: what it stops is going on now.
pub fn icon_alert_button(id: impl Into<ElementId>, symbol: Symbol, cx: &App) -> Button {
    icon_button(id, symbol, cx).icon(symbol.icon().text_color(palette(cx).warn))
}

fn text_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .label(label)
        .h(CONTROL)
        .px(px(12.))
        .rounded(RADIUS_SM)
        .text_size(TEXT_LABEL)
        .font_weight(FontWeight::MEDIUM)
}

/// Button with a label on a soft grey fill.
pub fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    text_button(id, label).secondary()
}

/// The one button a surface is there for, filled with ember.
pub fn primary_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    text_button(id, label).primary()
}

/// Button with a red label, for what cannot be undone.
pub fn danger_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    text_button(id, label).danger()
}

fn bare(button: Button, cx: &App) -> Button {
    let palette = palette(cx);
    let look = ButtonCustomVariant::new(cx)
        .color(gpui_kit::transparent_black())
        .foreground(palette.muted.into())
        .hover(palette.bg2.into())
        .hover_foreground(palette.fg.into())
        .active(palette.bg3.into());
    button.custom(look).border_0()
}

/// Button without a fill until the pointer is on it.
pub fn ghost_button(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Button {
    bare(text_button(id, label), cx).px(px(8.))
}

/// A [`ghost_button`] as wide as a list, with its icon and label in line with those of the rows in it.
pub fn row_button(id: impl Into<ElementId>, symbol: Symbol, label: impl Into<SharedString>, cx: &App) -> Button {
    let label = label.into();
    bare(Button::new(id), cx)
        .accessibility_label(label.clone())
        .h(CONTROL)
        .w_full()
        .px(px(8.))
        .rounded(RADIUS_SM)
        .text_size(TEXT_LABEL)
        .font_weight(FontWeight::MEDIUM)
        .child(h_flex().flex_1().gap(px(8.)).child(icon_column().child(symbol.icon())).child(label))
}

/// The column at the start of a row where its icon is centred, so that all icons share an axis and all names an edge.
pub fn icon_column() -> Div {
    h_flex().flex_none().w(px(20.)).justify_center()
}

/// Greys `button` out, if `disabled`. Prefer it to the button's own `.disabled` for buttons with a label: that one
/// fades the fill, and faded ember is neither readable nor quiet.
pub fn disable(button: Button, disabled: bool, cx: &App) -> Button {
    let palette = palette(cx);
    button.disabled(disabled).when(disabled, |button| button.bg(palette.bg2).text_color(palette.faint.alpha(0.7)))
}

/// A button 36 points tall, for a sheet or an empty screen with one thing to do.
pub fn large(button: Button) -> Button {
    button.h(CONTROL_LARGE).px(px(16.)).text_size(TEXT_BODY)
}

/// Icons side by side in one well, each on or off by itself: the hex view and the send bar.
#[derive(IntoElement)]
pub struct IconToggles {
    id: ElementId,
    items: Vec<(Symbol, SharedString, bool)>,
    disabled: bool,
    on_change: Option<OnChange<(usize, bool)>>,
}

impl IconToggles {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self { id: id.into(), items: Vec::new(), disabled: false, on_change: None }
    }

    /// Adds an icon. `name` is its tooltip and its spoken name.
    pub fn item(mut self, symbol: Symbol, name: impl Into<SharedString>, on: bool) -> Self {
        self.items.push((symbol, name.into(), on));
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Called with the place of the icon that was pressed, from 0, and whether it should now be on.
    pub fn on_change(mut self, handler: impl Fn(&(usize, bool), &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(std::rc::Rc::new(handler));
        self
    }
}

impl RenderOnce for IconToggles {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let shown: Vec<bool> = self.items.iter().map(|(_, _, on)| *on).collect();
        let toggles = self.items.into_iter().enumerate().map(|(index, (symbol, name, on))| {
            segment(Toggle::new(index).child(symbol.icon()).tooltip(name), on, cx).checked(on)
        });
        well(
            ToggleGroup::new(self.id).children(toggles).when_some(self.on_change, |group, on_change| {
                group.on_click(move |now: &Vec<bool>, window, cx| {
                    for (index, (now, before)) in now.iter().zip(&shown).enumerate() {
                        if now != before {
                            on_change(&(index, *now), window, cx);
                        }
                    }
                })
            }),
            self.disabled,
            cx,
        )
    }
}

/// The opacity of a segmented or pop-up picker that cannot be used.
pub(super) const DISABLED: f32 = 0.4;

/// The grey well segments lie in: 28 points tall with 2 points of it showing around them. All of it is faded when it is
/// `disabled`, so that which segment is chosen can still be seen.
pub(super) fn well(group: ToggleGroup, disabled: bool, cx: &App) -> impl IntoElement {
    let group = group.disabled(disabled).small().h(CONTROL).p(px(2.)).gap(px(2.)).rounded(RADIUS_SM);
    div().flex_none().when(disabled, |well| well.opacity(DISABLED)).child(group.bg(palette(cx).bg2))
}

/// One segment, lifted out of the well when it is chosen.
pub(super) fn segment(toggle: Toggle, chosen: bool, cx: &App) -> Toggle {
    let palette = palette(cx);
    toggle
        .h(px(24.))
        .px(px(8.))
        .min_w(px(30.))
        .rounded(RADIUS_XS)
        .text_size(TEXT_LABEL)
        .font_weight(FontWeight::MEDIUM)
        .text_color(if chosen { palette.fg } else { palette.muted })
        .when(chosen, |toggle| toggle.bg(palette.segment).shadow(surface::segment_shadow(cx)))
}

/// Makes `button` carry out a command. Its tooltip is `tooltip` with the command's shortcut.
///
/// The command goes to whatever has the keyboard, and from there outwards to the window and the app, as one from the
/// menus does.
pub fn command(button: Button, tooltip: impl Into<SharedString>, action: impl gpui_kit::Action) -> Button {
    button
        .tooltip_with_action(tooltip, &action, None)
        .on_click(move |_, window, cx| window.dispatch_action(action.boxed_clone(), cx))
}

/// "Hex View (⇧⌘H)", for tooltips that take only text.
pub fn with_shortcut(name: &str, action: &dyn gpui_kit::Action, window: &Window) -> SharedString {
    let binding = window.highest_precedence_binding_for_action(action);
    match binding.as_ref().and_then(|binding| binding.keystrokes().first()) {
        Some(keys) => format!("{name} ({})", Kbd::format(keys.inner())).into(),
        None => name.to_owned().into(),
    }
}
