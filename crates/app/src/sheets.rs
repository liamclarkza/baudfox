//! Small sheets: one field and a button, and questions with two.

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{WindowExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, PathPromptOptions, Render, SharedString,
    Styled as _, Subscription, Window, div, px,
};
use std::path::PathBuf;

use crate::theme::{SHEET_INSET, TEXT_BODY, TEXT_LABEL, mono, palette};
use crate::widgets::{
    FormRow, Sheet, SheetFooter, SheetHeader, Tone, button, confirm_sheet, danger_button, disable, large_field, note,
    open_sheet, primary_button,
};

/// Does what the sheet is for with the text that was entered. An error is shown in the sheet, which stays open.
type Finish = Box<dyn Fn(&str, &mut Window, &mut App) -> Result<(), SharedString>>;

/// A sheet that asks for a line of text.
pub struct TextSheet {
    title: SharedString,
    explanation: Option<SharedString>,
    confirm: SharedString,
    mono: bool,
    /// Whether nothing at all is an answer too.
    may_be_empty: bool,
    text: Entity<InputState>,
    error: Option<SharedString>,
    finish: Finish,
    _follow: Subscription,
}

/// What a [`TextSheet`] says.
#[derive(Default)]
pub struct Question {
    pub title: SharedString,
    pub explanation: Option<SharedString>,
    pub placeholder: SharedString,
    pub text: SharedString,
    /// The name of the main button.
    pub confirm: SharedString,
    pub mono: bool,
    pub may_be_empty: bool,
}

impl TextSheet {
    pub fn new(
        question: Question,
        finish: impl Fn(&str, &mut Window, &mut App) -> Result<(), SharedString> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let Question { title, explanation, placeholder, text, confirm, mono, may_be_empty } = question;
        let text = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(text));
        let follow = cx.subscribe(&text, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.error = None;
                cx.notify();
            }
        });
        let finish = Box::new(finish);
        Self { title, explanation, confirm, mono, may_be_empty, text, error: None, finish, _follow: follow }
    }

    fn can_confirm(&self, cx: &App) -> bool {
        self.may_be_empty || !self.text.read(cx).value().trim().is_empty()
    }
}

impl Sheet for TextSheet {
    fn confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.can_confirm(cx) {
            return false;
        }
        let text = self.text.read(cx).value();
        self.error = (self.finish)(text.trim(), window, cx).err();
        cx.notify();
        self.error.is_none()
    }
}

impl Render for TextSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let confirm = disable(primary_button("confirm", self.confirm.clone()), !self.can_confirm(cx), cx);
        let field = large_field(&self.text, window, cx).when(self.mono, |field| field.font_family(mono(cx)));
        v_flex()
            .child(SheetHeader::new(self.title.clone()))
            .child(
                v_flex()
                    .px(SHEET_INSET)
                    .pb(SHEET_INSET)
                    .gap(px(14.))
                    .children(
                        self.explanation
                            .clone()
                            .map(|text| div().text_size(TEXT_LABEL).text_color(palette(cx).muted).child(text)),
                    )
                    .child(field.aria_label(self.title.clone()))
                    .children(self.error.clone().map(|error| note(error, Tone::Bad, cx))),
            )
            .child(
                SheetFooter::new()
                    .child(button("cancel", "Cancel").on_click(|_, window, cx| window.close_dialog(cx)))
                    .child(confirm.on_click(confirm_sheet(cx))),
            )
    }
}

/// Opens a [`TextSheet`] with the keyboard in its field.
pub fn ask_for_text(
    question: Question,
    finish: impl Fn(&str, &mut Window, &mut App) -> Result<(), SharedString> + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let sheet = cx.new(|cx| TextSheet::new(question, finish, window, cx));
    open_sheet(&sheet, px(380.), window, cx);
    let text = sheet.read(cx).text.clone();
    window.defer(cx, move |window, cx| {
        text.update(cx, |text, cx| {
            text.focus(window, cx);
            text.select_all(window, cx);
        });
    });
}

type GoAhead = Box<dyn Fn(&mut Window, &mut App)>;

/// A sheet that says something, or asks whether to go ahead with what cannot be undone.
struct MessageSheet {
    title: SharedString,
    text: SharedString,
    /// The name of the button that goes ahead, and what it does. Without it there is only OK.
    question: Option<(SharedString, GoAhead)>,
}

impl Sheet for MessageSheet {
    /// Enter only closes it: what cannot be undone has to be meant.
    fn confirm(&mut self, _: &mut Window, _: &mut Context<Self>) -> bool {
        true
    }
}

impl Render for MessageSheet {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let footer = match &self.question {
            None => SheetFooter::new().child(primary_button("ok", "OK").on_click(confirm_sheet(cx))),
            Some((name, _)) => SheetFooter::new().child(button("cancel", "Cancel").on_click(confirm_sheet(cx))).child(
                danger_button("go-ahead", name.clone()).on_click(cx.listener(|this, _, window, cx| {
                    window.close_dialog(cx);
                    if let Some((_, go_ahead)) = &this.question {
                        go_ahead(window, cx);
                    }
                })),
            ),
        };
        v_flex()
            .child(SheetHeader::new(self.title.clone()))
            .child(
                div()
                    .px(SHEET_INSET)
                    .pb(SHEET_INSET)
                    .text_size(TEXT_BODY)
                    .text_color(palette(cx).muted)
                    .child(self.text.clone()),
            )
            .child(footer)
    }
}

fn open_message(
    title: SharedString,
    text: SharedString,
    question: Option<(SharedString, GoAhead)>,
    window: &mut Window,
    cx: &mut App,
) {
    let sheet = cx.new(|_| MessageSheet { title, text, question });
    open_sheet(&sheet, px(420.), window, cx);
}

/// Asks whether to go ahead with something that cannot be undone.
pub fn ask(
    title: impl Into<SharedString>,
    text: impl Into<SharedString>,
    confirm: &'static str,
    go_ahead: impl Fn(&mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    open_message(title.into(), text.into(), Some((confirm.into(), Box::new(go_ahead))), window, cx);
}

/// Tells the user something that they have to know.
pub fn tell(title: impl Into<SharedString>, text: impl Into<SharedString>, window: &mut Window, cx: &mut App) {
    open_message(title.into(), text.into(), None, window, cx);
}

/// Row with a folder and a button to choose another.
pub fn folder_row(
    id: &'static str,
    label: &'static str,
    folder: &std::path::Path,
    chosen: impl Fn(PathBuf, &mut App) + 'static,
    cx: &App,
) -> FormRow {
    let chosen = std::rc::Rc::new(chosen);
    FormRow::new(label)
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_ellipsis_middle()
                // A shortened path is a little narrower than its place.
                .text_right()
                .font_family(mono(cx))
                .text_size(TEXT_LABEL)
                .text_color(palette(cx).muted)
                .child(baudfox_session::home_relative(folder)),
        )
        .child(button(id, "Choose…").on_click(move |_, window, cx| {
            let options =
                PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) };
            let chosen = chosen.clone();
            choose_paths(
                options,
                move |mut paths, _, cx| {
                    if let Some(folder) = paths.pop() {
                        chosen(folder, cx);
                    }
                },
                window,
                cx,
            );
        }))
}

/// Opens the system's file panel, and goes on if something was chosen.
pub fn choose_paths(
    options: PathPromptOptions,
    then: impl Fn(Vec<PathBuf>, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let answer = cx.prompt_for_paths(options);
    window
        .spawn(cx, async move |cx| {
            let result = answer.await;
            let _ = cx.update(|window, cx| match result {
                Ok(Ok(Some(paths))) => then(paths, window, cx),
                // Closed without choosing.
                Ok(Ok(None)) | Err(_) => (),
                Ok(Err(error)) => tell("The file panel could not be opened", format!("{error:#}"), window, cx),
            });
        })
        .detach();
}
