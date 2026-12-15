use std::rc::Rc;

use baudfox_core::settings::Choice;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Toggle, ToggleGroup};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, App, ElementId, IntoElement, ParentElement as _, RenderOnce, SharedString, Styled as _, Window, div, px,
};

use super::{DISABLED, OnChange, button, segment, well};
use crate::theme::{mono, palette};

/// Lets a menu be as tall as the window has room for. Where that is not enough it scrolls.
pub fn long_menu(menu: PopupMenu, window: &Window) -> PopupMenu {
    menu.scrollable(true).max_h(window.viewport_size().height - px(90.))
}

/// All the values of a [`Choice`], with their names.
fn options_of<C: Choice>() -> Vec<(C, SharedString)> {
    C::ALL.iter().map(|&choice| (choice, choice.label().into())).collect()
}

/// A few choices side by side, for when all of them should be seen: parity, stop bits, the tabs of a sheet.
#[derive(IntoElement)]
pub struct Segmented<T: Copy + PartialEq + 'static> {
    id: ElementId,
    options: Vec<(T, SharedString)>,
    selected: T,
    label: Option<SharedString>,
    disabled: bool,
    on_change: Option<OnChange<T>>,
}

impl<T: Copy + PartialEq + 'static> Segmented<T> {
    pub fn new(id: impl Into<ElementId>, options: impl IntoIterator<Item = (T, SharedString)>, selected: T) -> Self {
        Self {
            id: id.into(),
            options: options.into_iter().collect(),
            selected,
            label: None,
            disabled: false,
            on_change: None,
        }
    }

    /// Every value of a core setting, such as `Segmented::choices("parity", line.parity)`.
    pub fn choices(id: impl Into<ElementId>, selected: T) -> Self
    where
        T: Choice,
    {
        Self::new(id, options_of(), selected)
    }

    /// What is being chosen, for screen readers. A [`super::FormRow`]'s label is only seen.
    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    /// Called with a value other than the one shown.
    pub fn on_change(mut self, handler: impl Fn(&T, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl<T: Copy + PartialEq + 'static> RenderOnce for Segmented<T> {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let values: Vec<T> = self.options.iter().map(|(value, _)| *value).collect();
        let selected = self.selected;
        let toggles = self.options.into_iter().enumerate().map(|(index, (value, name))| {
            segment(Toggle::new(index).label(name), value == selected, cx).checked(value == selected)
        });
        let group = ToggleGroup::new(self.id)
            .single()
            .children(toggles)
            .when_some(self.label, |group, label| group.accessibility_label(label))
            .when_some(self.on_change, |group, on_change| {
                group.on_click(move |now: &Vec<bool>, window, cx| {
                    // Pressing the chosen segment would turn it off, which leaves nothing chosen: it stays.
                    let chosen = values.iter().zip(now).find(|(value, on)| **on && **value != selected);
                    if let Some((value, _)) = chosen {
                        on_change(value, window, cx);
                    }
                })
            });
        well(group, self.disabled, cx)
    }
}

/// A button showing the current value, which opens a menu of all of them.
#[derive(IntoElement)]
pub struct Picker<T: Clone + PartialEq + 'static> {
    id: ElementId,
    options: Vec<(T, SharedString)>,
    selected: T,
    shown: Option<SharedString>,
    mono: bool,
    disabled: bool,
    tooltip: Option<SharedString>,
    on_change: Option<OnChange<T>>,
}

impl<T: Clone + PartialEq + 'static> Picker<T> {
    pub fn new(id: impl Into<ElementId>, options: impl IntoIterator<Item = (T, SharedString)>, selected: T) -> Self {
        Self {
            id: id.into(),
            options: options.into_iter().collect(),
            selected,
            shown: None,
            mono: false,
            disabled: false,
            tooltip: None,
            on_change: None,
        }
    }

    /// Every value of a core setting, such as `Picker::choices("flow-control", line.flow_control)`.
    pub fn choices(id: impl Into<ElementId>, selected: T) -> Self
    where
        T: Choice,
    {
        Self::new(id, options_of(), selected)
    }

    /// Text for the button instead of the name of the value: "115200 8N1" over a menu of baud rates.
    pub fn shown(mut self, text: impl Into<SharedString>) -> Self {
        self.shown = Some(text.into());
        self
    }

    /// Draws the value in the monospaced font, for numbers that are read digit by digit.
    pub fn mono(mut self) -> Self {
        self.mono = true;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    /// Called with the value picked, also when it is the one already shown.
    pub fn on_change(mut self, handler: impl Fn(&T, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl<T: Clone + PartialEq + 'static> RenderOnce for Picker<T> {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let name = self.options.iter().find(|(value, _)| *value == self.selected).map(|(_, name)| name.clone());
        let shown = self.shown.or(name).unwrap_or_else(|| "—".into());
        let (options, selected, on_change) = (Rc::new(self.options), self.selected, self.on_change);
        let palette = palette(cx);
        let button = button(self.id, shown)
            // The chevron has space of its own on its right, so there is less of it here than on the left.
            .pl(px(10.))
            .pr(px(8.))
            .dropdown_caret(true)
            .disabled(self.disabled)
            // Faded as a whole below. By itself the button would fade all but the chevron.
            .when(self.disabled, |button| button.bg(palette.bg2).text_color(palette.fg))
            .when(self.mono, |button| button.font_family(mono(cx)))
            .when_some(self.tooltip, |button, tooltip| button.tooltip(tooltip))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, window, _| {
                options.iter().fold(long_menu(menu, window), |menu, (value, name)| {
                    let (value, on_change) = (value.clone(), on_change.clone());
                    menu.item(PopupMenuItem::new(name.clone()).checked(value == selected).on_click(
                        move |_, window, cx| {
                            if let Some(on_change) = &on_change {
                                on_change(&value, window, cx);
                            }
                        },
                    ))
                })
            });
        div().flex_none().when(self.disabled, |picker| picker.opacity(DISABLED)).child(button)
    }
}
