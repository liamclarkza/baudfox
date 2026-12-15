use std::ops::RangeInclusive;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::h_flex;
use gpui_kit::{
    App, ClickEvent, ElementId, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, RenderOnce,
    SharedString, Styled as _, Task, Window, div, px,
};

use super::{OnChange, icon_button};
use crate::icons::Symbol;
use crate::theme::{CONTROL, RADIUS_SM, RADIUS_XS, TEXT_LABEL, mono, palette};

/// How long a button is held before it repeats, and how fast it then does.
const HOLD: Duration = Duration::from_millis(400);
const REPEAT: Duration = Duration::from_millis(60);

/// A number with − and + buttons, which repeat while they are held.
#[derive(IntoElement)]
pub struct NumberStepper {
    id: ElementId,
    value: u32,
    range: RangeInclusive<u32>,
    step: u32,
    unit: Option<SharedString>,
    on_change: Option<OnChange<u32>>,
}

/// Lasts from one frame to the next, so that a button being held steps from the value of the moment.
///
/// It goes when the stepper leaves the screen, and the repeating with it. So whatever repeats must not keep it alive.
struct Held {
    value: u32,
    /// Whether this press has stepped already, so that letting go is not one step more.
    repeated: bool,
    repeating: Option<Task<()>>,
}

impl Held {
    /// Ends a press. Returns whether it has stepped already.
    fn release(&mut self) -> bool {
        self.repeating = None;
        std::mem::take(&mut self.repeated)
    }
}

impl NumberStepper {
    pub fn new(id: impl Into<ElementId>, value: u32, range: RangeInclusive<u32>) -> Self {
        Self { id: id.into(), value, range, step: 1, unit: None, on_change: None }
    }

    pub fn step(mut self, step: u32) -> Self {
        self.step = step;
        self
    }

    /// Written after the number: "ms".
    pub fn unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.unit = Some(unit.into());
        self
    }

    /// Called with each new value, always within the range.
    pub fn on_change(mut self, handler: impl Fn(&u32, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

/// One step up or down from `value`, stopping at the ends of `range`.
fn stepped(value: u32, up: bool, step: u32, range: &RangeInclusive<u32>) -> u32 {
    let next = if up { value.saturating_add(step) } else { value.saturating_sub(step) };
    next.clamp(*range.start(), *range.end())
}

impl RenderOnce for NumberStepper {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let held = window.use_keyed_state(self.id.clone(), cx, |_, _| Held {
            value: self.value,
            repeated: false,
            repeating: None,
        });
        held.update(cx, |held, _| held.value = self.value);

        let (range, step, on_change) = (self.range.clone(), self.step, self.on_change);
        let take_step = Rc::new({
            let held = held.downgrade();
            move |up: bool, window: &mut Window, cx: &mut App| -> bool {
                let Some(held) = held.upgrade() else { return false };
                let before = held.read(cx).value;
                let value = stepped(before, up, step, &range);
                if value == before {
                    return false;
                }
                held.update(cx, |held, _| held.value = value);
                if let Some(on_change) = &on_change {
                    on_change(&value, window, cx);
                }
                true
            }
        });
        let side = |id: &'static str, symbol: Symbol, name: &'static str, up: bool, at_end: bool| -> Button {
            let step = take_step.clone();
            let press = take_step.clone();
            let (start, stop) = (held.clone(), held.clone());
            icon_button(id, symbol, cx)
                .icon(symbol.sized(13.0))
                .tooltip(name)
                .w(px(30.))
                .h(px(24.))
                .rounded(RADIUS_XS)
                .disabled(at_end)
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    let (press, pressed) = (press.clone(), start.downgrade());
                    let repeating = window.spawn(cx, async move |cx| {
                        cx.background_executor().timer(HOLD).await;
                        if pressed.update(cx, |held, _| held.repeated = true).is_err() {
                            return;
                        }
                        while let Ok(true) = cx.update(|window, cx| press(up, window, cx)) {
                            cx.background_executor().timer(REPEAT).await;
                        }
                    });
                    start.update(cx, |held, _| {
                        held.repeated = false;
                        held.repeating = Some(repeating);
                    });
                })
                .on_click(move |event, window, cx| {
                    let stepped = stop.update(cx, |held, _| held.release());
                    if matches!(event, ClickEvent::Keyboard(_)) || !stepped {
                        step(up, window, cx);
                    }
                })
        };
        let text = match &self.unit {
            Some(unit) => format!("{} {unit}", self.value),
            None => self.value.to_string(),
        };
        let (released, outside) = (held.clone(), held.clone());
        h_flex()
            .id(self.id.clone())
            .flex_none()
            .gap(px(8.))
            .child(div().font_family(mono(cx)).text_size(TEXT_LABEL).text_color(palette(cx).fg1).child(text))
            .child(
                h_flex()
                    .h(CONTROL)
                    .p(px(2.))
                    .gap(px(2.))
                    .rounded(RADIUS_SM)
                    .bg(palette(cx).bg2)
                    .child(side("decrease", Symbol::Decrease, "Decrease", false, self.value <= *self.range.start()))
                    .child(side("increase", Symbol::Increase, "Increase", true, self.value >= *self.range.end())),
            )
            // Let go outside the button, or on one that was disabled when the value reached the end. A button that does
            // take the click has done so by now.
            .on_mouse_up(MouseButton::Left, move |_, _, cx| released.update(cx, |held, _| _ = held.release()))
            .on_mouse_up_out(MouseButton::Left, move |_, _, cx| outside.update(cx, |held, _| _ = held.release()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_stop_at_the_ends_of_the_range() {
        assert_eq!(stepped(250, true, 10, &(10..=5000)), 260);
        assert_eq!(stepped(4995, true, 10, &(10..=5000)), 5000);
        assert_eq!(stepped(15, false, 10, &(10..=5000)), 10);
        assert_eq!(stepped(0, false, 1, &(0..=1000)), 0);
        assert_eq!(stepped(u32::MAX, true, 1, &(0..=u32::MAX)), u32::MAX);
    }
}
