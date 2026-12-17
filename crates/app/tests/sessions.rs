//! Sessions worked through the window: what is typed and clicked, and what a device gets and shows.

use std::time::{Duration, Instant};

use baudfox_app::actions::{Os, SendBreak, ToggleHexView, ToggleLog, ToggleSendBar};
use baudfox_app::app;
use baudfox_app::demo::{self, ADAPTER, Demo};
use baudfox_app::main_window::{MainWindow, Placement};
use baudfox_app::session_settings::Tab;
use baudfox_app::terminal_element::Grid;
use baudfox_app::title_bar::Chrome;
use baudfox_core::ports::{PortChange, PortKind};
use baudfox_core::settings::{LineEnding, SendMode};
use baudfox_core::transport::TransportError;
use baudfox_session::{Session, State};
use gpui_kit::base::Root;
use gpui_kit::component::WindowExt as _;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    Action, AnyWindowHandle, AppContext as _, ClipboardItem, Entity, EntityInputHandler as _, ExternalPaths,
    FileDropEvent, Modifiers, MouseButton, Pixels, Point, ScrollDelta, ScrollEvent, TestAppContext, point, px, size,
};

/// Long enough for a busy computer; nothing waits this long unless it fails.
const LIMIT: Duration = Duration::from_secs(20);

struct App<'a> {
    cx: &'a mut TestAppContext,
    window: AnyWindowHandle,
    main: Entity<MainWindow>,
    demo: Demo,
}

impl<'a> App<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        // Devices live on threads of their own.
        cx.executor().allow_parking();
        cx.update(app::init);
        let mut made = None;
        let window = cx.open_window(size(px(1180.), px(740.)), |window, cx| {
            let demo = Demo::new(cx);
            app::use_workspace(&demo.workspace, cx);
            let main = cx
                .new(|cx| MainWindow::new(demo.workspace.clone(), &Placement::default(), Chrome::CURRENT, window, cx));
            made = Some((demo, main.clone()));
            Root::new(main, window, cx)
        });
        let (demo, main) = made.unwrap();
        let mut app = Self { cx, window: window.into(), main, demo };
        app.settle();
        app
    }

    /// With the adapter connected.
    fn connected(cx: &'a mut TestAppContext) -> Self {
        let mut app = Self::new(cx);
        let demo = &app.demo;
        app.cx.update(|cx| demo.connect(ADAPTER, cx));
        app.until("open", |app| app.read(Session::is_open));
        app
    }

    fn settle(&mut self) {
        self.cx.run_until_parked();
        let _ = self.cx.update_window(self.window, |_, window, cx| window.render_frame(cx));
        self.cx.run_until_parked();
    }

    fn until(&mut self, what: &str, mut done: impl FnMut(&mut Self) -> bool) {
        let end = Instant::now() + LIMIT;
        loop {
            self.settle();
            if done(self) {
                return;
            }
            assert!(Instant::now() < end, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
            self.cx.executor().advance_clock(Duration::from_millis(5));
        }
    }

    fn session(&mut self) -> Entity<Session> {
        self.demo.workspace.read_with(self.cx, |workspace, _| workspace.selected_session().cloned()).unwrap()
    }

    fn read<T>(&mut self, read: impl FnOnce(&Session) -> T) -> T {
        self.session().read_with(self.cx, |session, _| read(session))
    }

    fn change<T>(&mut self, change: impl FnOnce(&mut Session) -> T) -> T {
        let result = self.session().update(self.cx, |session, cx| {
            cx.notify();
            change(session)
        });
        self.settle();
        result
    }

    fn shown(&mut self) -> String {
        self.read(|session| {
            let lines = session.terminal().snapshot().lines.into_iter().map(|line| line.text.trim_end().to_owned());
            lines.collect::<Vec<_>>().join("\n")
        })
    }

    fn until_shown(&mut self, text: &str) {
        self.until(text, |app| app.shown().contains(text));
    }

    fn press(&mut self, keys: &str) {
        self.cx.update_window(self.window, |_, window, cx| window.press(keys, cx)).unwrap();
        self.settle();
    }

    fn type_text(&mut self, text: &str) {
        self.cx.update_window(self.window, |_, window, cx| window.input(text, cx)).unwrap();
        self.settle();
    }

    fn act(&mut self, action: impl Action) {
        self.cx.update_window(self.window, |_, window, cx| window.dispatch_action(Box::new(action), cx)).unwrap();
        self.settle();
    }

    fn click(&mut self, name: &str) {
        let at = self
            .cx
            .update_window(self.window, |_, window, _| {
                let found = window.find_all(name.to_owned());
                let found = if found.is_empty() { window.find_all_by_label(name) } else { found };
                let elements = window.elements();
                let names: Vec<_> = elements.iter().filter_map(|element| element.label()).collect();
                assert_eq!(found.len(), 1, "elements called {name} among {names:?}");
                found[0].bounds().center()
            })
            .unwrap();
        self.press_at(at);
        self.release_at(at);
    }

    fn press_at(&mut self, at: Point<Pixels>) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.pointer_move(at, None, cx);
                window.pointer_down(at, MouseButton::Left, cx);
            })
            .unwrap();
        self.settle();
    }

    fn drag_to(&mut self, at: Point<Pixels>) {
        self.cx
            .update_window(self.window, |_, window, cx| window.pointer_move(at, Some(MouseButton::Left), cx))
            .unwrap();
        self.settle();
    }

    fn release_at(&mut self, at: Point<Pixels>) {
        self.cx.update_window(self.window, |_, window, cx| window.pointer_up(at, MouseButton::Left, cx)).unwrap();
        self.settle();
    }

    fn grid(&mut self) -> Grid {
        self.main
            .read_with(self.cx, |main, cx| main.session_view().unwrap().read(cx).terminal().read(cx).grid())
            .unwrap()
    }

    /// The middle of the cell where `text` starts.
    fn cell_of(&mut self, text: &str) -> Point<Pixels> {
        let shown = self.shown();
        let (row, column) = shown
            .lines()
            .enumerate()
            .find_map(|(row, line)| line.find(text).map(|column| (row, column)))
            .unwrap_or_else(|| panic!("{text} is not in\n{shown}"));
        self.grid().cell_bounds(row, column..column + 1).center()
    }

    fn sheet_is_open(&mut self) -> bool {
        self.cx.update_window(self.window, |_, window, cx| window.has_active_dialog(cx)).unwrap()
    }

    /// Sheets come and go with an animation, which takes real time.
    fn let_animate(&mut self) {
        for _ in 0..12 {
            std::thread::sleep(Duration::from_millis(40));
            self.cx.executor().advance_clock(Duration::from_millis(100));
            self.settle();
        }
    }
}

fn shortcut(mac: &'static str, other: &'static str) -> &'static str {
    if Os::CURRENT == Os::Mac { mac } else { other }
}

#[gpui_kit::test]
fn a_port_is_chosen_connected_and_talked_to(cx: &mut TestAppContext) {
    let mut app = App::new(cx);
    app.click("FT232R USB UART");
    app.click("connect");
    app.until("open", |app| app.read(Session::is_open));
    let device = app.demo.device(ADAPTER);
    // The terminal has the keyboard by then.
    app.type_text("ls -l");
    app.press("enter");
    app.press("ctrl-c");
    app.press("up");
    app.press("tab");
    assert_eq!(device.take_written(), b"ls -l\r\x03\x1b[A\t");
    device.send(b"total 0\r\n");
    app.until_shown("total 0");
    app.click("connect");
    assert_eq!(app.read(|session| session.state().clone()), State::Closed);
    app.until("closed", |_| !device.is_open());
}

#[gpui_kit::test]
fn the_terminal_is_as_large_as_its_place(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let before = app.read(|session| (session.terminal().columns(), session.terminal().rows()));
    assert!(before.0 > 80 && before.1 > 24, "{before:?}");
    app.act(ToggleHexView);
    let beside_hex = app.read(|session| session.terminal().columns());
    assert!(beside_hex < before.0);
    app.act(ToggleSendBar);
    let over_bar = app.read(|session| session.terminal().rows());
    assert!(over_bar < before.1);
    app.act(ToggleHexView);
    app.act(ToggleSendBar);
    assert_eq!(app.read(|session| (session.terminal().columns(), session.terminal().rows())), before);
}

#[gpui_kit::test]
fn text_is_selected_with_the_mouse_and_copied(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    app.demo.device(ADAPTER).send(b"version 1.2.3 ready\r\n");
    app.until_shown("version");
    let (start, end) = (app.cell_of("1.2.3"), app.cell_of(" ready"));
    let half = app.grid().cell.width * 0.4;
    app.press_at(point(start.x - half, start.y));
    app.drag_to(point(end.x - half, end.y));
    app.release_at(end);
    app.press(shortcut("cmd-c", "ctrl-shift-c"));
    assert_eq!(app.cx.read_from_clipboard().and_then(|item| item.text()).as_deref(), Some("1.2.3"));
    // Typing ends the selection.
    app.type_text("x");
    assert!(!app.read(|session| session.terminal().has_selection()));
}

#[gpui_kit::test]
fn the_clipboard_is_pasted_with_the_return_key_for_line_breaks(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    app.cx.write_to_clipboard(ClipboardItem::new_string("one\ntwo".into()));
    app.press(shortcut("cmd-v", "ctrl-shift-v"));
    assert_eq!(app.demo.device(ADAPTER).take_written(), b"one\rtwo");
}

#[gpui_kit::test]
fn the_wheel_scrolls_back_and_typing_returns(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let lines: String = (0..300).map(|line| format!("line {line}\r\n")).collect();
    app.demo.device(ADAPTER).send(lines.as_bytes());
    app.until_shown("line 299");
    let over = app.grid().cell_bounds(10, 10..11).center();
    let wheel = ScrollEvent { position: over, delta: ScrollDelta::Lines(point(0., 50.)), ..Default::default() };
    app.cx
        .update_window(app.window, |_, window, cx| {
            window.pointer_move(over, None, cx);
            window.dispatch_event(gpui_kit::PlatformInput::Scroll(wheel), cx);
        })
        .unwrap();
    app.settle();
    assert_eq!(app.read(|session| session.terminal().snapshot().scroll.below()), 50);
    app.type_text("x");
    assert_eq!(app.read(|session| session.terminal().snapshot().scroll.below()), 0);
    app.press("shift-pageup");
    assert!(app.read(|session| session.terminal().snapshot().scroll.below()) > 0);
}

#[gpui_kit::test]
fn text_is_found_from_the_newest_back(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    app.demo.device(ADAPTER).send(b"error 1\r\nfine\r\nerror 2\r\nERROR 3\r\n");
    app.until_shown("ERROR 3");
    app.press(shortcut("cmd-f", "ctrl-shift-f"));
    app.type_text("error");
    let status = |app: &mut App| app.read(|session| session.terminal().search_status()).map(|s| (s.current, s.matches));
    app.until("searched", |app| status(app) == Some((Some(3), 3)));
    app.press("enter");
    assert_eq!(status(&mut app), Some((Some(2), 3)));
    app.click("match-case");
    app.until("searched", |app| status(app) == Some((Some(2), 2)));
    // Escape gives the keyboard back.
    app.press("escape");
    assert_eq!(status(&mut app), None);
    app.type_text("x");
    assert_eq!(app.demo.device(ADAPTER).take_written(), b"x");
}

#[gpui_kit::test]
fn the_send_bar_sends_text_and_hex_and_says_what_is_wrong(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let device = app.demo.device(ADAPTER);
    app.act(ToggleSendBar);
    // It has the keyboard at once.
    app.type_text("AT\\r");
    app.press("enter");
    assert_eq!(device.take_written(), b"AT\r");
    app.press(shortcut("cmd-a", "ctrl-a"));
    app.type_text("\\q");
    app.press("enter");
    assert_eq!(device.take_written(), b"");
    app.click("Hex");
    app.press(shortcut("cmd-a", "ctrl-a"));
    app.act(ToggleSendBar);
    app.type_text("y");
    assert_eq!(device.take_written(), b"y", "the terminal has the keyboard again");
}

#[gpui_kit::test]
fn whole_lines_are_sent_from_their_own_field(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let device = app.demo.device(ADAPTER);
    app.change(|session| {
        let mut settings = session.settings().clone();
        settings.terminal.send_mode = SendMode::LineBuffered;
        settings.terminal.return_key = LineEnding::Crlf;
        session.update_settings(settings);
    });
    app.let_animate();
    app.type_text("status");
    assert_eq!(device.take_written(), b"");
    app.press("enter");
    assert_eq!(device.take_written(), b"status\r\n");
    app.press("up");
    app.press("enter");
    assert_eq!(device.take_written(), b"status\r\n", "brought back from the history");
    // Typed over the terminal it goes to the field as well.
    let terminal = app.grid().cell_bounds(5, 5..6).center();
    app.press_at(terminal);
    app.release_at(terminal);
    app.type_text("x");
    app.press("enter");
    assert_eq!(device.take_written(), b"x\r\n");
}

#[gpui_kit::test]
fn settings_are_changed_only_by_apply(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let parity = |app: &mut App| app.read(|session| session.settings().line.summary());
    for (button, after) in [("Cancel", "115200 8N1"), ("apply", "115200 8E1")] {
        app.cx
            .update_window(app.window, |_, window, cx| {
                app.main.update(cx, |main, cx| main.session_settings(Tab::Connection, window, cx));
            })
            .unwrap();
        app.let_animate();
        app.click("Even");
        assert_eq!(parity(&mut app), "115200 8N1");
        app.click(button);
        app.let_animate();
        assert!(!app.sheet_is_open());
        assert_eq!(parity(&mut app), after);
    }
    app.until_shown("Line settings: 115200 8E1");
    // The keyboard is back in the terminal.
    app.type_text("x");
    assert_eq!(app.demo.device(ADAPTER).take_written(), b"x");
}

#[gpui_kit::test]
fn a_path_that_is_not_there_is_said_to_be_missing_and_one_that_is_is_opened(cx: &mut TestAppContext) {
    let mut app = App::new(cx);
    app.demo.device("/dev/ttys009").unplug();
    app.press(shortcut("shift-cmd-o", "ctrl-shift-o"));
    app.let_animate();
    app.type_text("/dev/ttys009");
    app.press("enter");
    app.let_animate();
    assert!(app.sheet_is_open());
    app.press(shortcut("cmd-a", "ctrl-a"));
    app.type_text("/dev/ttys004");
    app.press("enter");
    app.let_animate();
    assert!(!app.sheet_is_open());
    app.until("open", |app| app.read(Session::is_open));
    assert_eq!(app.read(|session| session.port().path.clone()), "/dev/ttys004");
}

#[gpui_kit::test]
fn a_port_in_use_is_explained_and_can_be_tried_again(cx: &mut TestAppContext) {
    let mut app = App::new(cx);
    app.demo.device(ADAPTER).fail_to_open(TransportError::Busy("It is in use by screen.".into()));
    let demo = &app.demo;
    app.cx.update(|cx| demo.connect(ADAPTER, cx));
    app.until("failed", |app| matches!(app.read(|session| session.state().clone()), State::Failed(_)));
    app.click("banner-action");
    app.until("open", |app| app.read(Session::is_open));
}

#[gpui_kit::test]
fn a_device_that_was_unplugged_is_connected_again_when_it_returns(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let device = app.demo.device(ADAPTER);
    let ports = demo::ports();
    let adapter = ports.iter().find(|port| port.path == ADAPTER).cloned().unwrap();
    let without: Vec<_> = ports.iter().filter(|port| **port != adapter).cloned().collect();
    let change = |app: &mut App, ports: Vec<_>, added: Vec<_>, removed: Vec<_>| {
        app.demo.workspace.update(app.cx, |workspace, cx| {
            workspace.ports_changed(PortChange { ports, added, removed }, cx);
        });
    };
    device.unplug();
    change(&mut app, without, Vec::new(), vec![adapter.clone()]);
    app.until("waiting", |app| app.read(|session| *session.state() == State::Waiting));
    device.plug_in();
    change(&mut app, ports, vec![adapter], Vec::new());
    app.until("open again", |app| app.read(Session::is_open));
    device.send(b"hello again");
    app.until_shown("hello again");
}

#[gpui_kit::test]
fn commands_reach_the_session_wherever_the_keyboard_is(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    app.click("Filter ports");
    app.act(SendBreak);
    app.until_shown("Sending break (250 ms)");
    app.act(ToggleLog);
    assert!(app.read(|session| session.log_file().is_some()));
    app.act(ToggleLog);
    app.until_shown("Log saved");
}

#[gpui_kit::test]
fn the_filter_narrows_the_list(cx: &mut TestAppContext) {
    let mut app = App::new(cx);
    let count = |app: &mut App| {
        app.demo.workspace.read_with(app.cx, |workspace, cx| {
            workspace.groups(cx).iter().map(|group| group.entries.len()).sum::<usize>()
        })
    };
    assert_eq!(count(&mut app), 6);
    app.click("Filter ports");
    app.type_text("segger");
    assert_eq!(count(&mut app), 2);
    app.press("escape");
    assert_eq!(count(&mut app), 6);
}

#[gpui_kit::test]
fn dropped_files_are_offered_to_be_sent(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("fw.bin");
    std::fs::write(&file, b"firmware").unwrap();
    let position = app.grid().cell_bounds(10, 10..11).center();
    let paths = ExternalPaths(vec![file].into());
    app.cx
        .update_window(app.window, |_, window, cx| {
            for event in [FileDropEvent::Entered { position, paths }, FileDropEvent::Submit { position }] {
                window.dispatch_event(gpui_kit::PlatformInput::FileDrop(event), cx);
                window.render_frame(cx);
            }
        })
        .unwrap();
    app.let_animate();
    assert!(app.sheet_is_open());
    app.click("start");
    app.until("started", |app| app.read(|session| session.transfer().is_some()));
    app.click("cancel-transfer");
    app.until("ended", |app| app.read(|session| session.transfer().is_none_or(|transfer| !transfer.is_running())));
}

#[gpui_kit::test]
fn a_device_is_renamed_and_forgotten(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let identity = app.read(|session| session.identity().to_owned());
    let window = app.window;
    let (main, its) = (app.main.clone(), identity.clone());
    app.cx.update_window(window, |_, window, cx| main.update(cx, |main, cx| main.rename(its, window, cx))).unwrap();
    app.let_animate();
    app.type_text("Roof station");
    app.press("enter");
    app.let_animate();
    assert_eq!(app.read(Session::name), "Roof station");

    let (main, its) = (app.main.clone(), identity.clone());
    app.cx.update_window(window, |_, window, cx| main.update(cx, |main, cx| main.forget(its, window, cx))).unwrap();
    app.let_animate();
    app.click("Forget");
    app.let_animate();
    app.demo.workspace.read_with(app.cx, |workspace, _| {
        assert_eq!(workspace.selection(), None);
        assert_eq!(workspace.friendly_name(&identity), None);
    });
    let device = app.demo.device(ADAPTER);
    app.until("closed", |_| !device.is_open());
}

#[gpui_kit::test]
fn the_send_bars_shortcut_sends_once(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    app.act(ToggleSendBar);
    app.type_text("AT");
    app.press(shortcut("cmd-enter", "ctrl-enter"));
    assert_eq!(app.demo.device(ADAPTER).take_written(), b"AT");
}

#[gpui_kit::test]
fn keys_work_after_a_composition_was_left_unfinished(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let terminal = app.main.read_with(app.cx, |main, cx| main.session_view().unwrap().read(cx).terminal().clone());
    // A dead key: the system marks its accent.
    app.cx
        .update_window(app.window, |_, window, cx| {
            terminal.update(cx, |view, cx| view.replace_and_mark_text_in_range(None, "^", None, window, cx));
        })
        .unwrap();
    app.settle();
    app.click("Filter ports");
    app.type_text("f");
    app.press("escape");
    app.press("enter");
    app.press("up");
    assert_eq!(app.demo.device(ADAPTER).take_written(), b"\r\x1b[A");
}

#[gpui_kit::test]
fn matches_are_counted_as_the_output_goes_on(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let device = app.demo.device(ADAPTER);
    device.send(b"error 1\r\n");
    app.until_shown("error 1");
    app.press(shortcut("cmd-f", "ctrl-shift-f"));
    app.type_text("error");
    let status = |app: &mut App| app.read(|session| session.terminal().search_status());
    app.until("counted", |app| status(app).is_some_and(|status| status.complete));
    device.send(&b"error again\r\n".repeat(500));
    app.until("counted again", |app| status(app).is_some_and(|status| status.complete && status.matches == 501));
}

#[gpui_kit::test]
fn finding_goes_on_with_what_was_last_looked_for(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    app.demo.device(ADAPTER).send(b"error 1\r\nerror 2\r\n");
    app.until_shown("error 2");
    app.press(shortcut("cmd-f", "ctrl-shift-f"));
    app.type_text("error");
    app.press("escape");
    assert_eq!(app.read(|session| session.terminal().search_status()), None);
    app.press(shortcut("shift-cmd-g", "ctrl-shift-h"));
    app.until("found", |app| app.read(|session| session.terminal().search_status()).is_some_and(|s| s.matches == 2));
}

#[gpui_kit::test]
fn a_line_being_typed_survives_a_look_at_the_history(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    app.change(|session| {
        let mut settings = session.settings().clone();
        settings.terminal.send_mode = SendMode::LineBuffered;
        session.update_settings(settings);
    });
    app.let_animate();
    app.type_text("old");
    app.press("enter");
    app.type_text("half a comm");
    app.press("up");
    app.press("down");
    app.demo.device(ADAPTER).take_written();
    app.press("enter");
    assert_eq!(app.demo.device(ADAPTER).take_written(), b"half a comm\r");
}

#[gpui_kit::test]
fn another_adapter_at_the_lost_ones_path_is_left_alone(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    let device = app.demo.device(ADAPTER);
    let ports = demo::ports();
    let adapter = ports.iter().find(|port| port.path == ADAPTER).cloned().unwrap();
    let mut other = adapter.clone();
    if let PortKind::Usb(usb) = &mut other.kind {
        usb.serial_number = Some("ANOTHER".into());
    }
    device.unplug();
    app.until("waiting", |app| app.read(|session| *session.state() == State::Waiting));
    device.plug_in();
    let mut now: Vec<_> = ports.into_iter().filter(|port| *port != adapter).collect();
    now.push(other.clone());
    app.demo.workspace.update(app.cx, |workspace, cx| {
        workspace.ports_changed(PortChange { ports: now, added: vec![other], removed: vec![adapter] }, cx);
    });
    let end = Instant::now() + Duration::from_secs(12);
    while Instant::now() < end {
        app.settle();
        assert!(!app.read(Session::is_open), "connected to another device");
        std::thread::sleep(Duration::from_millis(20));
        app.cx.executor().advance_clock(Duration::from_millis(20));
    }
}

#[gpui_kit::test]
fn sheets_keep_their_buttons_in_a_low_window(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    app.cx.simulate_window_resize(app.window, app::MIN_WINDOW_SIZE);
    app.settle();
    let window = app.window;
    let main = app.main.clone();
    app.cx
        .update_window(window, |_, window, cx| {
            main.update(cx, |main, cx| main.session_settings(Tab::Connection, window, cx));
        })
        .unwrap();
    app.let_animate();
    let bottom = app.cx.update_window(window, |_, window, _| window.find("apply").bounds().bottom()).unwrap();
    assert!(bottom <= app::MIN_WINDOW_SIZE.height - px(16.), "{bottom:?}");
    app.click("apply");
    app.let_animate();
    assert!(!app.sheet_is_open());
}

#[gpui_kit::test]
fn modifiers_do_not_type_letters(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    // A shortcut that belongs to nobody.
    app.press(shortcut("cmd-j", "super-j"));
    assert_eq!(app.demo.device(ADAPTER).take_written(), b"");
    assert_eq!(Modifiers::default(), Modifiers::none());
}

/// The whole way: keys pressed in the window come out of a real pseudo-terminal, and what it sends is shown.
#[cfg(unix)]
#[gpui_kit::test]
fn a_real_terminal_device_is_talked_to(cx: &mut TestAppContext) {
    use std::ffi::CStr;
    use std::fs::File;
    use std::io::{Read as _, Write as _};
    use std::os::fd::FromRawFd as _;
    use std::sync::Arc;

    use baudfox_app::workspace::Workspace;

    // SAFETY: plain calls on a descriptor that is checked first and then owned by the file.
    let (mut device, path) = unsafe {
        let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
        assert!(fd >= 0);
        let device = File::from_raw_fd(fd);
        assert_eq!(libc::grantpt(fd), 0);
        assert_eq!(libc::unlockpt(fd), 0);
        (device, CStr::from_ptr(libc::ptsname(fd)).to_str().unwrap().to_owned())
    };
    cx.executor().allow_parking();
    cx.update(app::init);
    let mut made = None;
    let window = cx.open_window(size(px(1180.), px(740.)), |window, cx| {
        let demo = Demo::without_ports(cx);
        let store = demo.workspace.read(cx).store().clone();
        let workspace = cx.new(|cx| Workspace::new(store, Arc::new(baudfox_session::SystemConnector), cx));
        let main = cx.new(|cx| MainWindow::new(workspace.clone(), &Placement::default(), Chrome::CURRENT, window, cx));
        made = Some((Demo { workspace, connector: demo.connector }, main.clone()));
        Root::new(main, window, cx)
    });
    let (demo, main) = made.unwrap();
    let mut app = App { cx, window: window.into(), main, demo };
    let session = app.demo.workspace.update(app.cx, |workspace, cx| workspace.open_path(&path, cx)).unwrap();
    app.cx.update(|cx| baudfox_app::workspace::connect(&session, cx));
    app.until("open", |app| app.read(Session::is_open));
    app.type_text("hello");
    app.press("enter");
    let mut typed = [0; 6];
    device.read_exact(&mut typed).unwrap();
    assert_eq!(&typed, b"hello\r");
    device.write_all(b"\x1b[32mhi there\x1b[0m\r\n").unwrap();
    app.until_shown("hi there");
    app.change(Session::disconnect);
}

#[gpui_kit::test]
fn a_block_of_messages_stays_in_the_terminal_when_it_is_scrolled(cx: &mut TestAppContext) {
    let mut app = App::connected(cx);
    app.change(|session| (1..=100).for_each(|number| session.notice(&format!("message {number}"))));
    // At its end the block begins far above what is in view, at its start it ends far below, and in between it does both.
    for line in [100, 0, 30] {
        app.change(|session| session.terminal_mut().scroll_to_line(line));
        let window = app.window;
        app.cx
            .update_window(window, |_, window, _| {
                let scale = window.scale_factor();
                let area = window.find("terminal-area").bounds().scale(scale);
                let taller = |quad: &gpui_kit::Quad| quad.bounds.size.height > area.size.height;
                let blocks: Vec<_> = window.painted_quads().into_iter().filter(taller).collect();
                let blocks: Vec<_> = blocks.iter().filter(|quad| quad.bounds.left() > area.left()).collect();
                assert!(!blocks.is_empty(), "no block at line {line}");
                for block in blocks {
                    let seen = block.bounds.intersect(&block.content_mask.bounds);
                    assert!(seen.top() >= area.top() && seen.bottom() <= area.bottom(), "{seen:?} is not in {area:?}");
                }
            })
            .unwrap();
    }
}
