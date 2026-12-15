//! The bars under the terminal: one to type whole lines in, and one to send text with escapes or hex bytes.

use baudfox_core::send::highlight;
use baudfox_core::settings::{Choice as _, LineEnding};
use baudfox_session::{SentItem, Session, State};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp, TextDecoration};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Div, Entity, Focusable as _, FontWeight, HighlightStyle, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px,
};

use crate::actions::{SEND_BAR_CONTEXT, SubmitSendBar};
use crate::icons::Symbol;
use crate::theme::{TEXT_BODY, TEXT_LABEL, mono, palette};
use crate::widgets::{Picker, Segmented, Tone, card, command, disable, icon_button, note, primary_button};
use crate::workspace::Workspace;

/// A slim card with one row of controls, 6 points from its edge on every side. Bare text at an end adds 6 of its own.
fn bar(cx: &App) -> Div {
    // The edge is one of the six.
    card(cx).flex_none().w_full().p(px(5.))
}

/// A field without a well of its own, as the bar is one.
fn bare_field(state: &Entity<InputState>, cx: &App) -> Input {
    Input::new(state).appearance(false).px_0().text_size(TEXT_BODY).font_family(mono(cx))
}

// MARK: Whole lines

/// Types lines that are sent as a whole. Up and Down bring back earlier ones.
pub struct LineInput {
    session: Entity<Session>,
    text: Entity<InputState>,
    /// The place in the history that is shown, counted from the oldest.
    recalled: Option<usize>,
    /// What was being typed when the history was opened.
    draft: SharedString,
    _follow: Vec<Subscription>,
}

impl LineInput {
    pub fn new(session: Entity<Session>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = cx.new(|cx| InputState::new(window, cx));
        let follow = vec![
            cx.subscribe_in(&text, window, |this, _, event, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.send(window, cx);
                }
            }),
            cx.observe(&session, |_, _, cx| cx.notify()),
        ];
        Self { session, text, recalled: None, draft: SharedString::default(), _follow: follow }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |text, cx| text.focus(window, cx));
    }

    /// Adds text where the cursor is, and takes the keyboard.
    pub fn insert(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |state, cx| {
            state.insert(text.replace(['\r', '\n'], " "), window, cx);
            state.focus(window, cx);
        });
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let line = self.text.read(cx).value();
        // One that could not be sent stays; the status bar says why.
        let sent = self.session.update(cx, |session, cx| {
            cx.notify();
            session.send_line(&line)
        });
        if sent {
            self.recalled = None;
            self.text.update(cx, |text, cx| text.set_value("", window, cx));
        }
    }

    fn recall(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        let history = self.session.read(cx).line_history();
        let now = self.recalled.unwrap_or(history.len()).min(history.len());
        if now == history.len() {
            self.draft = self.text.read(cx).value();
        }
        let next = if older { now.saturating_sub(1) } else { (now + 1).min(history.len()) };
        let line = history.get(next).cloned().map_or_else(|| self.draft.clone(), SharedString::from);
        self.recalled = Some(next);
        self.text.update(cx, |text, cx| text.set_value(line, window, cx));
    }
}

impl Render for LineInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);
        let ending = self.session.read(cx).settings().terminal.return_key.label();
        self.text.update(cx, |text, cx| {
            text.set_placeholder(format!("Type a line. Return sends it with {ending}."), window, cx);
        });
        bar(cx)
            .id("line-input")
            .test_support()
            .on_action(cx.listener(|this, _: &MoveUp, window, cx| this.recall(true, window, cx)))
            .on_action(cx.listener(|this, _: &MoveDown, window, cx| this.recall(false, window, cx)))
            .child(
                h_flex()
                    .h(px(28.))
                    .px(px(6.))
                    .gap(px(8.))
                    .child(Symbol::Prompt.sized(13.).text_color(palette.accent))
                    .child(div().flex_1().min_w_0().child(bare_field(&self.text, cx).aria_label("Line to send")))
                    .child(div().flex_none().text_size(px(11.)).text_color(palette.faint).child("↑↓ history")),
            )
    }
}

// MARK: Text with escapes, and hex

const ESCAPES: &[(&str, &str)] = &[
    ("\\r  \\n  \\t", "Carriage return, line feed, tab"),
    ("\\e  \\0", "Escape (0x1B), null"),
    ("\\x1B", "Byte in hex"),
    ("\\d027", "Byte in decimal"),
    ("^C", "Control character (Ctrl-C = 0x03)"),
    ("\\\\  \\^", "A literal \\ or ^"),
];

pub struct SendBar {
    workspace: Entity<Workspace>,
    session: Entity<Session>,
    text: Entity<InputState>,
    hex: bool,
    ending: Option<LineEnding>,
    error: Option<SharedString>,
    _follow: Vec<Subscription>,
}

impl SendBar {
    pub fn new(
        workspace: Entity<Workspace>,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hex = workspace.read(cx).layout().send_bar_hex;
        let text = cx.new(|cx| InputState::new(window, cx));
        let follow = vec![
            cx.subscribe_in(&text, window, |this, _, event, _, cx| match event {
                InputEvent::Change => {
                    this.error = None;
                    this.color(cx);
                }
                // With ⌘ or Ctrl it is `SubmitSendBar`, which comes as well.
                InputEvent::PressEnter { secondary, .. } if !secondary => this.send(cx),
                InputEvent::PressEnter { .. } | InputEvent::Focus | InputEvent::Blur => (),
            }),
            cx.observe(&session, |_, _, cx| cx.notify()),
        ];
        Self { workspace, session, text, hex, ending: None, error: None, _follow: follow }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.text.update(cx, |text, cx| text.focus(window, cx));
    }

    pub fn has_focus(&self, window: &Window, cx: &App) -> bool {
        self.text.focus_handle(cx).is_focused(window)
    }

    /// Puts something in the field, as when it is picked from the history.
    pub fn fill(&mut self, item: &SentItem, window: &mut Window, cx: &mut Context<Self>) {
        self.set_hex(item.hex, cx);
        self.text.update(cx, |text, cx| {
            text.set_value(item.text.clone(), window, cx);
            text.focus(window, cx);
        });
        self.color(cx);
    }

    fn set_hex(&mut self, hex: bool, cx: &mut Context<Self>) {
        self.hex = hex;
        self.error = None;
        self.workspace.read(cx).update_layout(|layout| layout.send_bar_hex = hex);
        self.color(cx);
        cx.notify();
    }

    /// Colours escapes, and in both modes what cannot be sent.
    fn color(&self, cx: &mut Context<Self>) {
        let (palette, hex) = (palette(cx), self.hex);
        self.text.update(cx, |text, cx| {
            let tokens = highlight(&text.value(), hex);
            let colored = tokens.into_iter().map(|token| {
                let color = if token.valid { palette.escape } else { palette.warn };
                TextDecoration::new(token.range, HighlightStyle { color: Some(color.into()), ..Default::default() })
            });
            text.set_decorations(colored.collect(), cx);
        });
    }

    fn can_send(&self, cx: &App) -> bool {
        self.session.read(cx).is_open() && !self.text.read(cx).value().is_empty()
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        let text = self.text.read(cx).value();
        let (hex, ending) = (self.hex, self.ending);
        let result = self.session.update(cx, |session, cx| {
            cx.notify();
            session.send_string(&text, hex, ending)
        });
        self.error = result.err().map(|error| error.to_string().into());
        cx.notify();
    }

    fn history(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let items: Vec<_> = self.session.read(cx).send_history().iter().rev().take(50).cloned().collect();
        let this = cx.weak_entity();
        icon_button("sent-history", Symbol::History, cx).tooltip("Recently Sent").dropdown_menu(move |menu, _, _| {
            if items.is_empty() {
                return menu.label("Nothing sent yet");
            }
            items.iter().fold(menu.scrollable(true).max_w(px(360.)), |menu, item| {
                let (this, item) = (this.clone(), item.clone());
                let name = if item.hex { format!("Hex: {}", item.text) } else { item.text.clone() };
                menu.item(PopupMenuItem::new(name).on_click(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.fill(&item, window, cx));
                }))
            })
        })
    }
}

/// Opens a table of what the send bar takes for characters that cannot be typed.
fn escapes_help(cx: &App) -> impl IntoElement + use<> {
    let button: Button = icon_button("escapes", Symbol::Help, cx).tooltip("Escape Sequences");
    Popover::new("escapes-help").trigger(button).anchor(gpui_kit::Anchor::BottomRight).content(|_, _, cx| {
        let palette = palette(cx);
        let rows = ESCAPES.iter().map(|(code, meaning)| {
            h_flex()
                .gap(px(16.))
                .child(div().w(px(84.)).flex_none().font_family(mono(cx)).text_color(palette.accent).child(*code))
                .child(div().text_color(palette.fg1).child(*meaning))
        });
        v_flex()
            .px(px(4.))
            // A line of text has space of its own over it.
            .pb(px(2.))
            .gap(px(8.))
            .text_size(TEXT_LABEL)
            .child(div().text_size(TEXT_BODY).font_weight(FontWeight::SEMIBOLD).child("Escape Sequences"))
            .children(rows)
    })
}

impl Render for SendBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hint = if self.hex { "Hex bytes, such as 01 02 FF" } else { "Text to send" };
        self.text.update(cx, |text, cx| text.set_placeholder(hint, window, cx));
        let endings = [(None, SharedString::from("No ending"))]
            .into_iter()
            .chain(LineEnding::ALL.iter().map(|ending| (Some(*ending), format!("+ {}", ending.label()).into())));
        let closed = matches!(self.session.read(cx).state(), State::Closed | State::Failed(_));
        let send = disable(primary_button("send", "Send"), !self.can_send(cx), cx);
        let row = h_flex()
            .gap(px(8.))
            .child(
                Segmented::new("send-as", [(false, "Text".into()), (true, "Hex".into())], self.hex)
                    .label("Send as")
                    .on_change(cx.listener(|this, hex, _, cx| this.set_hex(*hex, cx))),
            )
            .child(div().flex_1().min_w_0().child(bare_field(&self.text, cx).aria_label("Text to send")))
            .children((!self.hex).then(|| escapes_help(cx)))
            .child(Picker::new("ending", endings, self.ending).tooltip("Line ending added to what is sent").on_change(
                cx.listener(|this, ending, _, cx| {
                    this.ending = *ending;
                    cx.notify();
                }),
            ))
            .child(self.history(cx))
            .child(command(send, if closed { "Connect first" } else { "Send" }, SubmitSendBar));
        bar(cx)
            .id("send-bar")
            .test_support()
            .key_context(SEND_BAR_CONTEXT)
            .on_action(cx.listener(|this, _: &SubmitSendBar, _, cx| {
                if this.can_send(cx) {
                    this.send(cx);
                }
            }))
            .child(row)
            // Under the field, so that it is clear what it is about.
            .children(
                self.error
                    .clone()
                    .map(|error| div().pl(px(92.)).pt(px(4.)).pb(px(3.)).child(note(error, Tone::Bad, cx))),
            )
    }
}
