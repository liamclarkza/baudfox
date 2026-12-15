//! The bar that finds text in the terminal. It starts from the newest output, which is at the bottom, and Enter goes on
//! towards older.

use baudfox_session::Session;
use baudfox_terminal::SearchOptions;
use gpui_kit::component::h_flex;
use gpui_kit::component::input::{Escape, InputEvent, InputState};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, Task, Window, div, px,
};
use std::time::Duration;

use crate::actions::{FindNext, FindPrevious};
use crate::icons::Symbol;
use crate::theme::{TEXT_CAPTION, palette};
use crate::widgets::{field, floating, icon_button, icon_toggle};

/// Lines searched at a time, between frames.
const STEP: usize = 10_000;

pub struct FindBar {
    session: Entity<Session>,
    text: Entity<InputState>,
    options: SearchOptions,
    invalid: Option<SharedString>,
    /// Goes on while matches are still being counted.
    counting: Option<Task<()>>,
    _follow: Vec<Subscription>,
}

/// The bar is done with.
pub struct FindEvent;

impl EventEmitter<FindEvent> for FindBar {}

impl FindBar {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| InputState::new(window, cx).placeholder("Find"));
        let follow = vec![
            cx.subscribe(&text, |this, _, event, cx| match event {
                InputEvent::Change => this.search(cx),
                InputEvent::PressEnter { shift, .. } => this.go(*shift, cx),
                InputEvent::Focus | InputEvent::Blur => (),
            }),
            cx.observe(&session, |this, _, cx| {
                this.count(cx);
                cx.notify();
            }),
        ];
        Self { session, text, options: SearchOptions::default(), invalid: None, counting: None, _follow: follow }
    }

    /// Takes the keyboard, with `text` to find or else what was there, selected to be typed over.
    pub fn start(&mut self, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |state, cx| {
            if let Some(text) = text {
                state.set_value(text, window, cx);
            }
            state.focus(window, cx);
            state.select_all(window, cx);
        });
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let pattern = self.text.read(cx).value();
        let options = self.options;
        let result = self.session.update(cx, |session, cx| {
            let result = session.terminal_mut().set_search(&pattern, options);
            if result.is_ok() && !pattern.is_empty() {
                session.terminal_mut().search_previous();
            }
            cx.notify();
            result
        });
        self.invalid = result.err().map(|error| error.to_string().into());
        self.counting = None;
        self.count(cx);
        cx.notify();
    }

    /// Counts the matches that are not counted yet, without holding up the interface. Output that scrolls away has to be
    /// searched as well, so this starts again with it.
    fn count(&mut self, cx: &mut Context<Self>) {
        let unfinished = self.session.read(cx).terminal().search_status().is_some_and(|status| !status.complete);
        if !unfinished || self.counting.is_some() {
            return;
        }
        let session = self.session.clone();
        self.counting = Some(cx.spawn(async move |this, cx| {
            while !session.update(cx, |session, _| session.terminal_mut().advance_search(STEP)) {
                cx.background_executor().timer(Duration::from_millis(8)).await;
            }
            let _ = this.update(cx, |this, cx| {
                this.counting = None;
                cx.notify();
            });
            // The marks in the terminal.
            session.update(cx, |_, cx| cx.notify());
        }));
    }

    /// What is in the field, to begin with the next time.
    pub fn text(&self, cx: &gpui_kit::App) -> SharedString {
        self.text.read(cx).value()
    }

    /// Goes to the next match, towards newer output or older.
    pub fn go(&mut self, newer: bool, cx: &mut Context<Self>) {
        self.session.update(cx, |session, cx| {
            let terminal = session.terminal_mut();
            if newer {
                terminal.search_next()
            } else {
                terminal.search_previous()
            };
            cx.notify();
        });
    }

    /// "3 of 17".
    fn status(&self, cx: &Context<Self>) -> SharedString {
        if let Some(invalid) = &self.invalid {
            return invalid.clone();
        }
        match self.session.read(cx).terminal().search_status() {
            None => "".into(),
            Some(status) if status.matches == 0 && status.complete => "Not found".into(),
            Some(status) => {
                let total = format!("{}{}", status.matches, if status.complete { "" } else { "+" });
                status.current.map_or(total.clone(), |current| format!("{current} of {total}")).into()
            }
        }
    }
}

impl Render for FindBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);
        let status = self.status(cx);
        let option = |id, symbol, name: &'static str, on, change: fn(&mut SearchOptions)| {
            icon_toggle(id, symbol, on, cx).tooltip(name).on_click(cx.listener(move |this, _, _, cx| {
                change(&mut this.options);
                this.search(cx);
            }))
        };
        let case = option("match-case", Symbol::MatchCase, "Match case", self.options.case_sensitive, |options| {
            options.case_sensitive = !options.case_sensitive;
        });
        let regex = option("regex", Symbol::Regex, "Regular expression", self.options.regex, |options| {
            options.regex = !options.regex;
        });
        floating(cx)
            .id("find-bar")
            .occlude()
            .flex()
            .items_center()
            .w(px(420.))
            .p(px(5.))
            .gap(px(4.))
            .on_action(cx.listener(|_, _: &Escape, _, cx| cx.emit(FindEvent)))
            .child(div().flex_1().min_w_0().child(field(&self.text, window, cx)))
            .children((!status.is_empty()).then(|| {
                h_flex()
                    .flex_none()
                    .max_w(px(130.))
                    .px(px(4.))
                    .text_size(TEXT_CAPTION)
                    .text_color(if self.invalid.is_some() { palette.warn } else { palette.muted })
                    .child(div().truncate().child(status))
            }))
            .child(case)
            .child(regex)
            .child(
                icon_button("find-previous", Symbol::Up, cx)
                    .tooltip_with_action("Find Previous", &FindPrevious, None)
                    .on_click(cx.listener(|this, _, _, cx| this.go(false, cx))),
            )
            .child(
                icon_button("find-next", Symbol::Down, cx)
                    .tooltip_with_action("Find Next", &FindNext, None)
                    .on_click(cx.listener(|this, _, _, cx| this.go(true, cx))),
            )
            .child(
                icon_button("close-find", Symbol::Close, cx)
                    .tooltip("Close")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(FindEvent))),
            )
    }
}
