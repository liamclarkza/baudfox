//! A session's terminal: what it draws is in [`crate::terminal_element`], and here is what the keyboard and the mouse
//! do to it, and finding text in it.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use baudfox_core::settings::SendMode;
use baudfox_session::Session;
use baudfox_terminal::{Key, KeyModifiers, ScrollPosition, SelectionKind};
use gpui_kit::base::ScrollbarHandle;
use gpui_kit::component::input::{Copy, Paste, SelectAll};
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::{
    App, AppContext as _, Bounds, ClipboardItem, Context, CursorStyle, Entity, EntityInputHandler, EventEmitter,
    FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, Role, ScrollDelta, ScrollEvent,
    SharedString, Size, StatefulInteractiveElement as _, Styled as _, Subscription, Task, UTF16Selection, Window, div,
    point, px, size,
};

use crate::actions::{
    ClearScreen, ClearScrollback, Find, FindNext, FindPrevious, TERMINAL_CONTEXT, UseSelectionForFind,
};
use crate::find_bar::{FindBar, FindEvent};
use crate::terminal_element::{Cells, Grid, TerminalElement};
use crate::theme::mono;
use crate::workspace::Workspace;

/// From the card's edge to the cells, the same on every side.
const INSET: Pixels = px(12.);

const BLINK: Duration = Duration::from_millis(530);

/// Laying out this many lines again takes long enough to be felt while a window is resized.
const MANY_LINES: usize = 50_000;

pub struct TerminalView {
    workspace: Entity<Workspace>,
    session: Entity<Session>,
    focus: FocusHandle,
    grid: Rc<Cell<Option<Grid>>>,
    scrollbar: ScrollbarLink,
    /// Less than a line that the wheel has turned.
    wheel: f32,
    /// Where the pointer is while text is being selected with it.
    selecting: Option<Point<Pixels>>,
    scrolling_on: Option<Task<()>>,
    hovered: Option<(usize, usize)>,
    composing: Option<SharedString>,
    cursor_lit: bool,
    _blinking: Task<()>,
    /// Set while the window is being resized and the history is long.
    resizing: Option<Resizing>,
    find: Option<Entity<FindBar>>,
    /// What was last looked for.
    sought: SharedString,
    _follow: Vec<Subscription>,
}

/// A change of size that waits for the next one.
struct Resizing {
    columns: usize,
    rows: usize,
    /// Gone once it has waited long enough.
    timer: Option<Task<()>>,
}

/// Something was typed in the terminal while the session sends whole lines, so it belongs in the line's field.
pub struct TypedInLineMode(pub SharedString);

impl EventEmitter<TypedInLineMode> for TerminalView {}

impl Focusable for TerminalView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl TerminalView {
    pub fn new(
        workspace: Entity<Workspace>,
        session: Entity<Session>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let follow = vec![
            cx.observe(&session, |_, _, cx| cx.notify()),
            cx.observe(&workspace, |_, _, cx| cx.notify()),
            cx.on_focus(&focus, window, |this, _, cx| this.restart_blinking(cx)),
            cx.on_blur(&focus, window, |_, _, cx| cx.notify()),
        ];
        Self {
            workspace,
            session,
            focus,
            grid: Rc::default(),
            scrollbar: ScrollbarLink::default(),
            wheel: 0.,
            selecting: None,
            scrolling_on: None,
            hovered: None,
            composing: None,
            cursor_lit: true,
            _blinking: Task::ready(()),
            resizing: None,
            find: None,
            sought: SharedString::default(),
            _follow: follow,
        }
    }

    /// Where the cells were last drawn.
    pub fn grid(&self) -> Option<Grid> {
        self.grid.get()
    }

    pub fn find_bar(&self) -> Option<&Entity<FindBar>> {
        self.find.as_ref()
    }

    fn change(&self, cx: &mut Context<Self>, change: impl FnOnce(&mut Session)) {
        self.session.update(cx, |session, cx| {
            change(session);
            cx.notify();
        });
    }

    // MARK: From the element

    /// Whether the terminal is to keep its size for now, because a new one would take long and the next is on its way.
    pub(crate) fn waits_with_resizing(&mut self, columns: usize, rows: usize, cx: &mut Context<Self>) -> bool {
        let terminal = self.session.read(cx).terminal();
        let many = terminal.snapshot().scroll.total_lines > MANY_LINES;
        if columns == terminal.columns() || !many {
            self.resizing = None;
            return false;
        }
        match &self.resizing {
            Some(wanted) if (wanted.columns, wanted.rows) == (columns, rows) => wanted.timer.is_some(),
            _ => {
                let timer = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(Duration::from_millis(150)).await;
                    let _ = this.update(cx, |this, cx| {
                        if let Some(resizing) = &mut this.resizing {
                            resizing.timer = None;
                        }
                        cx.notify();
                    });
                });
                self.resizing = Some(Resizing { columns, rows, timer: Some(timer) });
                true
            }
        }
    }

    /// `place` is what the cells were given, which is a little more than they fill.
    pub(crate) fn scrolled(&self, scroll: &ScrollPosition, grid: &Grid, place: Bounds<Pixels>) {
        self.scrollbar.show(scroll, grid, place);
    }

    // MARK: Keyboard

    fn restart_blinking(&mut self, cx: &mut Context<Self>) {
        self.cursor_lit = true;
        self._blinking = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let blinks = this.update(cx, |this, cx| {
                    let cursor = this.session.read(cx).terminal().snapshot().cursor;
                    this.cursor_lit = !this.cursor_lit;
                    if cursor.is_some_and(|cursor| cursor.blinking) {
                        cx.notify();
                    }
                });
                if blinks.is_err() {
                    break;
                }
            }
        });
        cx.notify();
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let modifiers = stroke.modifiers;
        if modifiers.platform || self.composing.is_some() {
            return;
        }
        // On Windows these are the system's: they close the window and open its menu.
        if cfg!(windows) && modifiers.alt && !modifiers.control && matches!(stroke.key.as_str(), "f4" | "space") {
            return;
        }
        // AltGr, which Windows reports as both keys. The text it makes, perhaps with the next key, comes by itself.
        if modifiers.control && modifiers.alt && event.prefer_character_input {
            return;
        }
        let typed = stroke.key_char.as_deref();
        let key = match stroke.key.as_str() {
            "enter" => Key::Return,
            "backspace" => Key::Backspace,
            "tab" => Key::Tab,
            "escape" => Key::Escape,
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            // Scrolling, as in other terminals. Without Shift these go to the device.
            "pageup" if modifiers.shift => return self.scroll(cx, |terminal| terminal.scroll_pages(1)),
            "pagedown" if modifiers.shift => return self.scroll(cx, |terminal| terminal.scroll_pages(-1)),
            "home" if modifiers.shift => return self.scroll(cx, |terminal| terminal.scroll_to_top()),
            "end" if modifiers.shift => return self.scroll(cx, |terminal| terminal.scroll_to_bottom()),
            "home" => Key::Home,
            "end" => Key::End,
            "pageup" => Key::PageUp,
            "pagedown" => Key::PageDown,
            "insert" => Key::Insert,
            "delete" => Key::Delete,
            name => {
                let number = name.strip_prefix('f').and_then(|number| number.parse().ok());
                if let Some(number) = number {
                    Key::Function(number)
                } else if modifiers.control || modifiers.alt && !cfg!(target_os = "macos") {
                    Key::Character { key: if name == "space" { " " } else { name }, text: typed }
                } else {
                    // Text comes through the input handler below, so that accents and input methods work.
                    return;
                }
            }
        };
        if self.press(key, modifiers, window, cx) {
            cx.stop_propagation();
        }
    }

    fn press(&mut self, key: Key<'_>, modifiers: Modifiers, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let modifiers = KeyModifiers {
            shift: modifiers.shift,
            alt: modifiers.alt,
            control: modifiers.control,
            platform: modifiers.platform,
        };
        // On macOS Alt types characters of its own; elsewhere there are none it could type.
        let alt_is_meta = !cfg!(target_os = "macos");
        let pressed = self.session.update(cx, |session, cx| {
            let pressed = session.press(key, modifiers, alt_is_meta);
            if pressed {
                session.terminal_mut().clear_selection();
                cx.notify();
            }
            pressed
        });
        self.make_sounds(window, cx);
        self.restart_blinking(cx);
        pressed
    }

    /// Text from the keyboard or an input method.
    fn type_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if text.is_empty() {
            return;
        }
        if self.session.read(cx).settings().terminal.send_mode == SendMode::LineBuffered {
            cx.emit(TypedInLineMode(text.to_owned().into()));
            return;
        }
        // Text of an input method belongs to no key.
        let key = if text.chars().count() == 1 { text } else { "" };
        self.press(Key::Character { key, text: Some(text) }, Modifiers::default(), window, cx);
    }

    fn make_sounds(&self, window: &Window, cx: &mut Context<Self>) {
        let sounds = self.session.update(cx, |session, _| session.take_sounds());
        if sounds.refusal || sounds.bell && self.workspace.read(cx).preferences().bell_sound {
            window.play_system_bell();
        }
    }

    // MARK: Clipboard

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.session.read(cx).terminal().selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.paste_text(&text, window, cx);
        }
    }

    fn paste_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.read(cx).settings().terminal.send_mode == SendMode::LineBuffered {
            cx.emit(TypedInLineMode(text.to_owned().into()));
            return;
        }
        self.change(cx, |session| session.paste(text));
        self.make_sounds(window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.change(cx, |session| session.terminal_mut().select_all());
    }

    // MARK: Mouse

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        let Some(grid) = self.grid.get() else { return };
        let at = grid.cell_at(event.position);
        if event.modifiers.secondary(cx) && self.open_link(at.row, at.column, cx) {
            return;
        }
        self.selecting = Some(event.position);
        self.change(cx, |session| {
            let terminal = session.terminal_mut();
            if event.modifiers.shift && terminal.has_selection() {
                terminal.extend_selection(at);
                return;
            }
            terminal.start_selection(
                match event.click_count {
                    _ if event.modifiers.alt => SelectionKind::Block,
                    2 => SelectionKind::Word,
                    count if count >= 3 => SelectionKind::Line,
                    _ => SelectionKind::Simple,
                },
                at,
            );
        });
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(grid) = self.grid.get() else { return };
        if self.selecting.is_some() && event.pressed_button == Some(MouseButton::Left) {
            self.selecting = Some(event.position);
            self.extend_selection(cx);
            return;
        }
        let at = grid.cell_at(event.position);
        let over = usize::try_from(at.row).ok().map(|row| (row, at.column));
        let hovered =
            over.filter(|(row, column)| self.session.read(cx).terminal().snapshot().link_at(*row, *column).is_some());
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    /// Takes the selection to the pointer. While that is above or below the cells, the terminal scrolls on.
    fn extend_selection(&mut self, cx: &mut Context<Self>) {
        let (Some(position), Some(grid)) = (self.selecting, self.grid.get()) else { return };
        let at = grid.cell_at(position);
        self.change(cx, |session| session.terminal_mut().extend_selection(at));
        if (0..grid.rows as i32).contains(&at.row) {
            self.scrolling_on = None;
        } else if self.scrolling_on.is_none() {
            self.scrolling_on = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let _ = this.update(cx, |this, cx| {
                    this.scrolling_on = None;
                    this.extend_selection(cx);
                });
            }));
        }
    }

    fn mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.selecting.take().is_some() {
            self.scrolling_on = None;
            #[cfg(target_os = "linux")]
            if let Some(text) = self.session.read(cx).terminal().selected_text().filter(|text| !text.is_empty()) {
                cx.write_to_primary(ClipboardItem::new_string(text));
            }
            cx.notify();
        }
    }

    /// On Linux the middle button pastes what was last selected, anywhere.
    #[cfg(target_os = "linux")]
    fn middle_click(&mut self, _: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        if let Some(text) = cx.read_from_primary().and_then(|item| item.text()) {
            self.paste_text(&text, window, cx);
        }
    }

    fn open_link(&self, row: i32, column: usize, cx: &App) -> bool {
        let snapshot = self.session.read(cx).terminal().snapshot();
        let link = usize::try_from(row).ok().and_then(|row| snapshot.link_at(row, column));
        if let Some(link) = link {
            cx.open_url(&link.url);
        }
        link.is_some()
    }

    fn wheel(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        let Some(grid) = self.grid.get() else { return };
        self.wheel += match event.delta {
            ScrollDelta::Pixels(delta) => delta.y / grid.cell.height,
            ScrollDelta::Lines(delta) => delta.y,
        };
        let lines = self.wheel.trunc();
        self.wheel -= lines;
        if lines != 0. {
            self.scroll(cx, |terminal| terminal.scroll_lines(lines as i32));
        }
    }

    fn scroll(&mut self, cx: &mut Context<Self>, scroll: impl FnOnce(&mut baudfox_terminal::Terminal)) {
        self.change(cx, |session| scroll(session.terminal_mut()));
        cx.stop_propagation();
    }

    // MARK: Finding

    /// Opens the find bar, or goes to it.
    pub fn find(&mut self, _: &Find, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.selected_line(cx).or_else(|| self.find.is_none().then(|| self.sought.to_string()));
        self.open_find(text, window, cx);
    }

    /// The selected text, if it is within one line.
    fn selected_line(&self, cx: &App) -> Option<String> {
        self.session.read(cx).terminal().selected_text().filter(|text| !text.is_empty() && !text.contains('\n'))
    }

    fn open_find(&mut self, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let bar = match &self.find {
            Some(bar) => bar.clone(),
            None => {
                let session = self.session.clone();
                let bar = cx.new(|cx| FindBar::new(session, window, cx));
                cx.subscribe_in(&bar, window, |this, _, _: &FindEvent, window, cx| this.close_find(window, cx))
                    .detach();
                self.find = Some(bar.clone());
                bar
            }
        };
        bar.update(cx, |bar, cx| bar.start(text, window, cx));
        cx.notify();
    }

    fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(bar) = self.find.take() {
            self.sought = bar.read(cx).text(cx);
        }
        self.change(cx, |session| session.terminal_mut().clear_search());
        self.focus.focus(window, cx);
    }

    fn use_selection(&mut self, _: &UseSelectionForFind, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.session.read(cx).terminal().selected_text();
        if let Some(line) = selected.as_deref().and_then(|text| text.lines().next()).filter(|line| !line.is_empty()) {
            self.open_find(Some(line.to_owned()), window, cx);
        }
    }

    pub fn find_next(&mut self, _: &FindNext, window: &mut Window, cx: &mut Context<Self>) {
        self.go_on_finding(true, window, cx);
    }

    pub fn find_previous(&mut self, _: &FindPrevious, window: &mut Window, cx: &mut Context<Self>) {
        self.go_on_finding(false, window, cx);
    }

    /// Without the bar, this opens it with what was last looked for, which goes to the newest match.
    fn go_on_finding(&mut self, newer: bool, window: &mut Window, cx: &mut Context<Self>) {
        match self.find.clone() {
            Some(bar) => bar.update(cx, |bar, cx| bar.go(newer, cx)),
            None => self.open_find(Some(self.sought.to_string()), window, cx),
        }
    }
}

impl Render for TerminalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(line) = self.scrollbar.take_wanted() {
            self.session.update(cx, |session, _| session.terminal_mut().scroll_to_line(line));
        }
        if !self.focus.is_focused(window) {
            // What was being composed is not finished here any more.
            self.composing = None;
        }
        self.make_sounds(window, cx);
        let preferences = self.workspace.read(cx).preferences();
        let family = preferences.font_name.clone().map_or_else(|| mono(cx), SharedString::from);
        let cells = Cells::new(family, px(preferences.font_size), window);
        let has_selection = self.session.read(cx).terminal().has_selection();
        let element = TerminalElement {
            view: cx.entity(),
            session: self.session.clone(),
            focus: self.focus.clone(),
            cells,
            grid: self.grid.clone(),
            cursor_lit: self.cursor_lit,
            composing: self.composing.clone(),
            hovered: self.hovered,
        };
        let cursor = if self.hovered.is_some() { CursorStyle::PointingHand } else { CursorStyle::IBeam };
        let focus = self.focus.clone();
        let terminal = div()
            .id("terminal")
            .role(Role::Terminal)
            .aria_label("Terminal")
            .key_context(TERMINAL_CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .p(INSET)
            // A message's block that begins above the view or ends below it is drawn whole.
            .overflow_hidden()
            .cursor(cursor)
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::use_selection))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::mouse_up))
            .on_scroll(cx.listener(Self::wheel))
            .child(element)
            .context_menu(move |menu, _, cx| {
                let pasteable = cx.read_from_clipboard().is_some_and(|item| item.text().is_some());
                menu.action_context(focus.clone())
                    .menu_with_enable("Copy", Box::new(Copy), has_selection)
                    .menu_with_enable("Paste", Box::new(Paste), pasteable)
                    .menu("Select All", Box::new(SelectAll))
                    .separator()
                    .menu("Clear Screen", Box::new(ClearScreen))
                    .menu("Clear Scrollback", Box::new(ClearScrollback))
            });
        #[cfg(target_os = "linux")]
        let terminal =
            div().size_full().on_mouse_down(MouseButton::Middle, cx.listener(Self::middle_click)).child(terminal);
        // Dragged outside, the pointer is not over the terminal any more but the selection goes on.
        let dragging = self.selecting.is_some();
        div()
            .relative()
            .size_full()
            .child(terminal)
            .children(dragging.then(|| DragWatch { view: cx.entity() }))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .w(INSET)
                    .py(px(4.))
                    .child(Scrollbar::vertical(&self.scrollbar)),
            )
            .children(
                self.find.clone().map(|find| div().absolute().top(INSET - px(1.)).right(INSET - px(1.)).child(find)),
            )
    }
}

/// Follows the pointer anywhere in the window while text is being selected.
struct DragWatch {
    view: Entity<TerminalView>,
}

impl IntoElement for DragWatch {
    type Element = gpui_kit::AnyElement;

    fn into_element(self) -> Self::Element {
        let view = self.view;
        gpui_kit::canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == gpui_kit::DispatchPhase::Capture && !bounds.contains(&event.position) {
                        view.update(cx, |view, cx| view.mouse_move(event, window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full()
        .into_any_element()
    }
}

// MARK: Input methods

impl EntityInputHandler for TerminalView {
    fn text_for_range(
        &mut self,
        _: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: 0..0, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composing.as_ref().map(|text| 0..text.encode_utf16().count())
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.composing = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = None;
        self.type_text(text, window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composing = (!text.is_empty()).then(|| text.to_owned().into());
        cx.notify();
    }

    /// Where the window of an input method goes: at the cursor.
    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        _: Bounds<Pixels>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let cursor = self.session.read(cx).terminal().snapshot().cursor?;
        Some(self.grid.get()?.cell_bounds(cursor.row, cursor.column..cursor.column + 1))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }
}

// MARK: Scrollbar

/// Lets the scrollbar work on the terminal, which counts in lines.
#[derive(Clone, Default)]
struct ScrollbarLink(Rc<RefCell<Scrolled>>);

#[derive(Default)]
struct Scrolled {
    position: ScrollPosition,
    line_height: Pixels,
    view: Bounds<Pixels>,
    /// The line that the user has dragged to the top.
    wanted: Option<usize>,
}

impl ScrollbarLink {
    fn show(&self, position: &ScrollPosition, grid: &Grid, place: Bounds<Pixels>) {
        let mut scrolled = self.0.borrow_mut();
        scrolled.position = *position;
        scrolled.line_height = grid.cell.height;
        // Up to the card's edge, so that the bar is beside the text and not on it.
        let size = size(place.size.width + INSET, grid.cell.height * grid.rows as f32);
        scrolled.view = Bounds { origin: place.origin, size };
    }

    fn take_wanted(&self) -> Option<usize> {
        self.0.borrow_mut().wanted.take()
    }
}

impl ScrollbarHandle for ScrollbarLink {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.0.borrow().view
    }

    fn offset(&self) -> Point<Pixels> {
        let scrolled = self.0.borrow();
        point(px(0.), -(scrolled.line_height * scrolled.position.first_line as f32))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        let mut scrolled = self.0.borrow_mut();
        if scrolled.line_height > px(0.) {
            scrolled.wanted = Some((-offset.y / scrolled.line_height).round().max(0.) as usize);
        }
    }

    fn content_size(&self) -> Size<Pixels> {
        let scrolled = self.0.borrow();
        size(scrolled.view.size.width, scrolled.line_height * scrolled.position.total_lines as f32)
    }
}
