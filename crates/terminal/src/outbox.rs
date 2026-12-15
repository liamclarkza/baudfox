//! What the emulator has to say to the rest of the app: answers for the device, the bell, the title.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use alacritty_terminal::event::{Event, EventListener};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi;

use crate::style::Palette;

/// Answers kept for the device until they are taken. A device that asks without end gets no more than this.
const MAX_ANSWERS: usize = 64 * 1024;

/// What happened since the events were last taken.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Events {
    /// The bell rang, once or more.
    pub bell: bool,
    /// The device changed the title. Empty when it went back to having none.
    pub title: Option<String>,
}

type ColorAnswer = Arc<dyn Fn(ansi::Rgb) -> String + Sync + Send>;

enum Answer {
    Text(String),
    Color(usize, ColorAnswer),
}

#[derive(Default)]
struct Contents {
    events: Events,
    title: String,
    waiting: Vec<Answer>,
    answers: Vec<u8>,
    muted: bool,
}

/// Collects the emulator's events. Clones share their contents: the emulator holds one and the terminal another.
#[derive(Clone, Default)]
pub(crate) struct Outbox(Arc<Mutex<Contents>>);

impl Outbox {
    fn contents(&self) -> MutexGuard<'_, Contents> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// While muted, answers are thrown away and the bell is silent.
    pub fn mute(&self, muted: bool) {
        self.contents().muted = muted;
    }

    pub fn take_events(&self) -> Events {
        std::mem::take(&mut self.contents().events)
    }

    pub fn reset_title(&self) {
        self.send_event(Event::ResetTitle);
    }

    pub fn take_answers(&self) -> Vec<u8> {
        std::mem::take(&mut self.contents().answers)
    }

    /// Turns what the device asked for into bytes. Colours need the palette, which the emulator does not know.
    pub fn answer(&self, palette: Option<&Palette>, colors: &Colors) {
        let mut contents = self.contents();
        for answer in std::mem::take(&mut contents.waiting) {
            let text = match answer {
                Answer::Text(text) => text,
                Answer::Color(index, text) => {
                    let set = (index < alacritty_terminal::term::color::COUNT).then(|| colors[index]).flatten();
                    match set.or_else(|| palette?.queried(index).map(Into::into)) {
                        Some(color) => text(color),
                        None => continue,
                    }
                }
            };
            if contents.answers.len() + text.len() <= MAX_ANSWERS {
                contents.answers.extend_from_slice(text.as_bytes());
            }
        }
    }
}

impl EventListener for Outbox {
    fn send_event(&self, event: Event) {
        let answer = match event {
            Event::PtyWrite(text) => Answer::Text(text),
            Event::ColorRequest(index, text) => Answer::Color(index, text),
            Event::Bell => {
                let mut contents = self.contents();
                contents.events.bell |= !contents.muted;
                return;
            }
            Event::Title(_) | Event::ResetTitle => {
                let title = if let Event::Title(title) = event { title } else { String::new() };
                let mut contents = self.contents();
                if contents.title != title {
                    contents.events.title = Some(title.clone());
                    contents.title = title;
                }
                return;
            }
            // The clipboard belongs to the user; the rest is of no use here.
            _ => return,
        };
        let mut contents = self.contents();
        if !contents.muted {
            contents.waiting.push(answer);
        }
    }
}
