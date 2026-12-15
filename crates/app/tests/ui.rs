//! The interface worked as a user works it: real components in windows that are not shown, real clicks and keys.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use baudfox_app::actions::{self, MenuState, Os, TERMINAL_CONTEXT, ToggleSidebar};
use baudfox_app::app;
use baudfox_app::demo::{self, ADAPTER, Demo};
use baudfox_app::gallery::{Gallery, PathEntered, SampleSheet};
use baudfox_app::main_window::{MainWindow, Placement};
use baudfox_app::theme::{Appearance, appearance};
use baudfox_app::title_bar::Chrome;
use baudfox_app::widgets::{NumberStepper, open_sheet};
use baudfox_core::settings::{FlowControl, Parity};
use gpui_kit::base::Root;
use gpui_kit::component::{ActiveTheme as _, WindowExt as _};
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, ParentElement as _, PlatformInput, Render, Styled as _, TestAppContext,
    Window, div, px, size,
};

fn open<V: Render>(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> (AnyWindowHandle, Entity<V>) {
    cx.update(app::init);
    let mut content = None;
    let window = cx.open_window(size(px(1180.), px(980.)), |window, cx| {
        let view = build(window, cx);
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    settle(cx, window.into());
    (window.into(), content.unwrap())
}

fn open_main_window(cx: &mut TestAppContext, chrome: Chrome) -> (AnyWindowHandle, Entity<MainWindow>) {
    open_window_at(cx, Placement::default(), chrome)
}

fn open_window_at(
    cx: &mut TestAppContext,
    placement: Placement,
    chrome: Chrome,
) -> (AnyWindowHandle, Entity<MainWindow>) {
    open(cx, move |window, cx| {
        let workspace = Demo::new(cx).workspace;
        app::use_workspace(&workspace, cx);
        cx.new(|cx| MainWindow::new(workspace, &placement, chrome, window, cx))
    })
}

fn select(cx: &mut TestAppContext, window: AnyWindowHandle, main: &Entity<MainWindow>, path: &str) {
    let port = demo::ports().into_iter().find(|port| port.path == path).unwrap();
    main.update(cx, |main, cx| {
        main.workspace().update(cx, |workspace, cx| workspace.select(&port.identity(), cx));
    });
    settle(cx, window);
}

fn settle(cx: &mut TestAppContext, window: AnyWindowHandle) {
    cx.run_until_parked();
    // A window that has closed has nothing left to draw.
    _ = cx.update_window(window, |_, window, cx| window.render_frame(cx));
}

/// Clicks the element with this spoken name.
fn click(cx: &mut TestAppContext, window: AnyWindowHandle, name: &str) {
    cx.update_window(window, |_, window, cx| {
        let at = window.find_by_label(name).bounds().center();
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
    })
    .unwrap();
    settle(cx, window);
}

fn press(cx: &mut TestAppContext, window: AnyWindowHandle, keys: &str) {
    cx.update_window(window, |_, window, cx| window.press(keys, cx)).unwrap();
    settle(cx, window);
}

fn sidebar_shortcut() -> &'static str {
    if Os::CURRENT == Os::Mac { "ctrl-cmd-s" } else { "ctrl-shift-m" }
}

#[gpui_kit::test]
fn a_command_in_the_windows_own_menu_is_carried_out_and_changes_its_title(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx, Chrome::Drawn);
    click(cx, window, "View");
    // The sidebar has a button of the same name.
    let hide = |window: &mut Window| window.within("popup-menu").find_by_label("Hide Sidebar").bounds().center();
    let at = cx.update_window(window, |_, window, _| hide(window)).unwrap();
    cx.update_window(window, |_, window, cx| {
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
        window.pointer_up(at, MouseButton::Left, cx);
    })
    .unwrap();
    settle(cx, window);
    assert!(main.read_with(cx, |main, _| main.sidebar_hidden()));

    click(cx, window, "View");
    cx.update_window(window, |_, window, _| {
        let menu = window.within("popup-menu");
        assert!(menu.try_find_by_label("Show Sidebar").is_some());
        assert!(menu.try_find_by_label("Hide Sidebar").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_command_that_cannot_be_used_is_greyed_out_in_the_windows_own_menu(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx, Chrome::Drawn);
    let disabled = |cx: &mut TestAppContext| {
        click(cx, window, "Terminal");
        let disabled = cx
            .update_window(window, |_, window, _| {
                window.within("popup-menu").find_by_label("Reset Terminal").disabled()
            })
            .unwrap();
        press(cx, window, "escape");
        disabled
    };
    assert_eq!(disabled(cx), Some(true));
    select(cx, window, &main, ADAPTER);
    assert_ne!(disabled(cx), Some(true));
}

#[gpui_kit::test]
fn the_sidebar_is_hidden_and_shown_by_its_shortcut_and_its_buttons(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx, Chrome::CURRENT);
    let hidden = |cx: &mut TestAppContext| main.read_with(cx, |main, _| main.sidebar_hidden());
    press(cx, window, sidebar_shortcut());
    assert!(hidden(cx));
    click(cx, window, "Show Sidebar");
    assert!(!hidden(cx));
    click(cx, window, "Hide Sidebar");
    assert!(hidden(cx));
    press(cx, window, sidebar_shortcut());
    assert!(!hidden(cx));
}

#[gpui_kit::test]
fn the_appearance_chosen_in_the_menu_is_applied_and_ticked(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx, Chrome::Drawn);
    cx.update_window(window, |_, window, cx| {
        window.dispatch_action(Box::new(actions::SetAppearance(Appearance::Dark)), cx);
    })
    .unwrap();
    settle(cx, window);
    cx.update(|cx| {
        assert_eq!(appearance(cx), Appearance::Dark);
        assert!(cx.theme().is_dark());
        assert_eq!(actions::menu_state(cx).appearance, Appearance::Dark);
    });
}

#[gpui_kit::test]
fn pickers_and_switches_report_what_was_chosen(cx: &mut TestAppContext) {
    let (window, gallery) = open(cx, |window, cx| cx.new(|cx| Gallery::new(window, cx)));

    cx.update_window(window, |_, window, cx| window.click("flow-control", cx)).unwrap();
    settle(cx, window);
    click(cx, window, "RTS/CTS");
    assert_eq!(gallery.read_with(cx, |gallery, _| gallery.flow_control()), FlowControl::RtsCts);

    click(cx, window, "Even");
    assert_eq!(gallery.read_with(cx, |gallery, _| gallery.parity()), Parity::Even);
    // The segment that is chosen already stays chosen.
    click(cx, window, "Even");
    assert_eq!(gallery.read_with(cx, |gallery, _| gallery.parity()), Parity::Even);

    click(cx, window, "Reconnect when a device returns");
    assert!(!gallery.read_with(cx, |gallery, _| gallery.reconnect()));

    // Two toggles in one well, each by itself.
    click(cx, window, "Send bar");
    assert_eq!(gallery.read_with(cx, |gallery, _| gallery.panes()), [true, true]);
    click(cx, window, "Hex view");
    assert_eq!(gallery.read_with(cx, |gallery, _| gallery.panes()), [false, true]);
}

#[gpui_kit::test]
fn a_picker_works_from_the_keyboard(cx: &mut TestAppContext) {
    let (window, gallery) = open(cx, |window, cx| cx.new(|cx| Gallery::new(window, cx)));
    cx.update_window(window, |_, window, cx| window.click("flow-control", cx)).unwrap();
    settle(cx, window);
    for key in ["down", "down", "enter"] {
        press(cx, window, key);
    }
    assert_eq!(gallery.read_with(cx, |gallery, _| gallery.flow_control()), FlowControl::RtsCts);
}

#[gpui_kit::test]
fn a_stepper_takes_one_step_for_a_click_and_repeats_while_held(cx: &mut TestAppContext) {
    let (window, gallery) = open(cx, |window, cx| cx.new(|cx| Gallery::new(window, cx)));
    let delay = |cx: &mut TestAppContext| gallery.read_with(cx, |gallery, _| gallery.delay());
    let button = |cx: &mut TestAppContext, name: &'static str| {
        cx.update_window(window, |_, window, _| window.within("break-duration").find_by_label(name).bounds().center())
            .unwrap()
    };
    let wait = |cx: &mut TestAppContext, milliseconds| {
        cx.executor().advance_clock(Duration::from_millis(milliseconds));
        settle(cx, window);
    };

    let increase = button(cx, "Increase");
    cx.update_window(window, |_, window, cx| {
        window.pointer_down(increase, MouseButton::Left, cx);
        window.pointer_up(increase, MouseButton::Left, cx);
    })
    .unwrap();
    settle(cx, window);
    assert_eq!(delay(cx), 260);
    wait(cx, 2000);
    assert_eq!(delay(cx), 260, "a click does not go on");

    let decrease = button(cx, "Decrease");
    cx.update_window(window, |_, window, cx| window.pointer_down(decrease, MouseButton::Left, cx)).unwrap();
    for _ in 0..200 {
        wait(cx, 60);
    }
    assert_eq!(delay(cx), 10, "it stops at the end of its range");
    cx.update_window(window, |_, window, cx| window.pointer_up(decrease, MouseButton::Left, cx)).unwrap();
    wait(cx, 1000);
    assert_eq!(delay(cx), 10);

    // Let go somewhere else.
    cx.update_window(window, |_, window, cx| window.pointer_down(increase, MouseButton::Left, cx)).unwrap();
    for _ in 0..10 {
        wait(cx, 60);
    }
    let held = delay(cx);
    assert!(held > 10);
    let elsewhere = gpui_kit::point(px(2.), px(2.));
    cx.update_window(window, |_, window, cx| {
        window.pointer_move(elsewhere, Some(MouseButton::Left), cx);
        window.pointer_up(elsewhere, MouseButton::Left, cx);
    })
    .unwrap();
    wait(cx, 2000);
    assert_eq!(delay(cx), held);
}

/// A stepper that can be taken off the screen.
struct Steppers {
    value: u32,
    shown: bool,
}

impl Render for Steppers {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stepper = self.shown.then(|| {
            NumberStepper::new("stepper", self.value, 0..=100).on_change(cx.listener(|this, value, _, cx| {
                this.value = *value;
                cx.notify();
            }))
        });
        div().size_full().p(px(20.)).children(stepper)
    }
}

fn hold(cx: &mut TestAppContext, window: AnyWindowHandle, name: &str, milliseconds: u64) {
    cx.update_window(window, |_, window, cx| {
        let at = window.find_by_label(name).bounds().center();
        window.pointer_move(at, None, cx);
        window.pointer_down(at, MouseButton::Left, cx);
    })
    .unwrap();
    pass(cx, window, milliseconds);
}

fn let_go(cx: &mut TestAppContext, window: AnyWindowHandle, name: &str) {
    cx.update_window(window, |_, window, cx| {
        let at = window.find_by_label(name).bounds().center();
        window.pointer_up(at, MouseButton::Left, cx);
    })
    .unwrap();
    settle(cx, window);
}

/// Lets time go by, drawing as often as a button repeats.
fn pass(cx: &mut TestAppContext, window: AnyWindowHandle, milliseconds: u64) {
    for _ in 0..milliseconds.div_ceil(60) {
        cx.executor().advance_clock(Duration::from_millis(60));
        settle(cx, window);
    }
}

#[gpui_kit::test]
fn a_stepper_taken_away_while_held_stops(cx: &mut TestAppContext) {
    let (window, steppers) = open(cx, |_, cx| cx.new(|_| Steppers { value: 5, shown: true }));
    let value = |cx: &mut TestAppContext| steppers.read_with(cx, |steppers, _| steppers.value);
    hold(cx, window, "Increase", 700);
    let held = value(cx);
    assert!(held > 5);
    steppers.update(cx, |steppers, cx| {
        steppers.shown = false;
        cx.notify();
    });
    settle(cx, window);
    let gone = value(cx);
    pass(cx, window, 3000);
    assert_eq!(value(cx), gone);
}

#[gpui_kit::test]
fn letting_go_of_a_stepper_is_not_one_step_more_and_the_next_press_counts(cx: &mut TestAppContext) {
    let (window, steppers) = open(cx, |_, cx| cx.new(|_| Steppers { value: 5, shown: true }));
    let value = |cx: &mut TestAppContext| steppers.read_with(cx, |steppers, _| steppers.value);
    // Somewhere within the range.
    hold(cx, window, "Increase", 700);
    let held = value(cx);
    assert!(held > 5);
    let_go(cx, window, "Increase");
    assert_eq!(value(cx), held);
    click(cx, window, "Increase");
    assert_eq!(value(cx), held + 1);

    // To its end, where the button is disabled while it is still held.
    hold(cx, window, "Decrease", 3000);
    assert_eq!(value(cx), 0);
    let_go(cx, window, "Decrease");
    press(cx, window, "tab");
    for expected in 1..=3 {
        press(cx, window, "space");
        assert_eq!(value(cx), expected);
    }
}

/// Opens the sample sheet over the main window, and keeps the paths it was confirmed with.
fn open_sample_sheet(cx: &mut TestAppContext) -> (AnyWindowHandle, Rc<RefCell<Vec<String>>>) {
    let (window, _) = open_main_window(cx, Chrome::CURRENT);
    let entered = Rc::new(RefCell::new(Vec::new()));
    cx.update_window(window, |_, window, cx| {
        let sheet = cx.new(|cx| SampleSheet::new(window, cx));
        let entered = entered.clone();
        cx.subscribe(&sheet, move |_, PathEntered(path), _| entered.borrow_mut().push(path.to_string())).detach();
        open_sheet(&sheet, px(380.), window, cx);
    })
    .unwrap();
    settle(cx, window);
    // The sheet comes in with an animation, which goes by the real clock.
    std::thread::sleep(Duration::from_millis(400));
    settle(cx, window);
    (window, entered)
}

fn sheet_is_open(cx: &mut TestAppContext, window: AnyWindowHandle) -> bool {
    // It goes out with one too.
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(40));
        cx.executor().advance_clock(Duration::from_millis(100));
        settle(cx, window);
    }
    cx.update_window(window, |_, window, cx| window.has_active_dialog(cx)).unwrap()
}

fn type_path(cx: &mut TestAppContext, window: AnyWindowHandle, path: &str) {
    cx.update_window(window, |_, window, cx| {
        let field = window.find_by_label("/dev/ttys004").bounds().center();
        window.pointer_down(field, MouseButton::Left, cx);
        window.pointer_up(field, MouseButton::Left, cx);
        window.render_frame(cx);
        window.input(path, cx);
    })
    .unwrap();
    settle(cx, window);
}

#[gpui_kit::test]
fn enter_carries_out_a_sheets_main_button_and_leaves_it_open_when_that_is_refused(cx: &mut TestAppContext) {
    let (window, entered) = open_sample_sheet(cx);
    // Nothing is entered yet, and the button is disabled.
    press(cx, window, "enter");
    assert!(sheet_is_open(cx, window));
    assert!(entered.borrow().is_empty());

    type_path(cx, window, "x");
    press(cx, window, "enter");
    assert!(!sheet_is_open(cx, window));
    assert_eq!(*entered.borrow(), ["x"]);
}

#[gpui_kit::test]
fn a_sheets_main_button_does_what_enter_does(cx: &mut TestAppContext) {
    let (window, entered) = open_sample_sheet(cx);
    click(cx, window, "Open");
    assert!(sheet_is_open(cx, window));
    type_path(cx, window, "x");
    click(cx, window, "Open");
    assert!(!sheet_is_open(cx, window));
    assert_eq!(*entered.borrow(), ["x"]);
}

#[gpui_kit::test]
fn enter_on_cancel_is_the_main_button_on_macos_and_cancel_elsewhere(cx: &mut TestAppContext) {
    let (window, entered) = open_sample_sheet(cx);
    type_path(cx, window, "x");
    press(cx, window, "tab");
    cx.update_window(window, |_, window, _| assert_eq!(window.find_by_label("Cancel").focused(), Some(true))).unwrap();
    press(cx, window, "enter");
    assert!(!sheet_is_open(cx, window));
    assert_eq!(entered.borrow().len(), if Os::CURRENT == Os::Mac { 1 } else { 0 });
}

#[gpui_kit::test]
fn the_bars_keep_their_controls_in_the_smallest_window_beside_the_widest_sidebar(cx: &mut TestAppContext) {
    let widest = Placement { sidebar_width: px(420.), ..Default::default() };
    let (window, main) = open_window_at(cx, widest, Chrome::CURRENT);
    select(cx, window, &main, ADAPTER);
    let sidebar = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| main.read(cx).placement(window, cx).sidebar_width).unwrap()
    };
    assert_eq!(sidebar(cx), px(420.));
    let wide = cx.update_window(window, |_, window, _| window.bounds().size).unwrap();
    cx.simulate_window_resize(window, app::MIN_WINDOW_SIZE);
    settle(cx, window);
    settle(cx, window);
    cx.update_window(window, |_, window, _| {
        let last = window.find("connect").bounds();
        assert_eq!(last.right(), app::MIN_WINDOW_SIZE.width - px(12.));
    })
    .unwrap();
    // It takes its width back with the room for it.
    cx.simulate_window_resize(window, wide);
    settle(cx, window);
    settle(cx, window);
    cx.update_window(window, |_, window, _| {
        assert_eq!(window.find_by_label("Hide Sidebar").bounds().right(), px(420. - 8.));
    })
    .unwrap();
}

/// Windows takes a press in a bar that nobody claims for the start of moving the window, and then the button never
/// learns that it was let go.
#[gpui_kit::test]
fn a_press_on_a_button_in_a_bar_does_not_move_the_window(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx, Chrome::Drawn);
    select(cx, window, &main, ADAPTER);
    cx.update_window(window, |_, window, cx| {
        let ids = [
            "rescan",
            "hide-sidebar",
            "baud-rate",
            "session-settings",
            "break",
            "timestamps",
            "transfer",
            "log",
            "clear",
            "connect",
        ];
        let mut places: Vec<_> = ids.iter().map(|id| (*id, window.find(*id).bounds().center(), false)).collect();
        for pane in [0_usize, 1] {
            let button = window.within("top-bar").within("panes").find(pane);
            places.push(("panes", button.bounds().center(), false));
        }
        let bar = window.find("top-bar").bounds();
        places.push(("the end of the bar", gpui_kit::point(bar.right() - px(4.), bar.center().y), true));
        for (name, position, moves) in places {
            window.pointer_move(position, None, cx);
            let press = MouseDownEvent { button: MouseButton::Left, position, click_count: 1, ..Default::default() };
            let unclaimed = window.dispatch_event(PlatformInput::MouseDown(press), cx).propagate;
            assert_eq!(unclaimed, moves, "{name}");
            // Let go elsewhere, so that nothing is carried out.
            window.pointer_up(gpui_kit::point(px(700.), px(500.)), MouseButton::Left, cx);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn in_full_screen_the_windows_own_bar_has_a_way_out(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx, Chrome::Drawn);
    let has_way_out = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, _| window.try_find("leave-full-screen").is_some()).unwrap()
    };
    let full_screen =
        |cx: &mut TestAppContext| cx.update_window(window, |_, window, _| window.is_fullscreen()).unwrap();
    let menus_start = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, _| window.find_by_label("File").bounds().left()).unwrap()
    };
    let before = menus_start(cx);
    assert!(!has_way_out(cx));
    press(cx, window, if Os::CURRENT == Os::Mac { "ctrl-cmd-f" } else { "ctrl-shift-f11" });
    assert!(full_screen(cx) && has_way_out(cx));
    assert_eq!(menus_start(cx), before, "nothing else moves");
    cx.update_window(window, |_, window, cx| window.click("leave-full-screen", cx)).unwrap();
    settle(cx, window);
    assert!(!full_screen(cx) && !has_way_out(cx));

    press(cx, window, if Os::CURRENT == Os::Mac { "ctrl-cmd-f" } else { "ctrl-shift-f11" });
    cx.update_window(window, |_, window, cx| window.click("close-window", cx)).unwrap();
    settle(cx, window);
    assert_eq!(cx.windows().len(), 0);
}

/// Stands for the terminal: it takes keys, and keeps them.
struct KeySink {
    focus_handle: FocusHandle,
    keys: Rc<RefCell<Vec<String>>>,
}

impl Render for KeySink {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let keys = self.keys.clone();
        div().size_full().child(
            div()
                .id("terminal")
                .key_context(TERMINAL_CONTEXT)
                .track_focus(&self.focus_handle)
                .on_key_down(move |event: &KeyDownEvent, _, _| keys.borrow_mut().push(event.keystroke.key.clone())),
        )
    }
}

#[gpui_kit::test]
fn every_key_a_device_may_need_reaches_the_terminal(cx: &mut TestAppContext) {
    let keys = Rc::new(RefCell::new(Vec::new()));
    let (window, _) = open(cx, {
        let keys = keys.clone();
        move |window, cx| {
            cx.new(|cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window, cx);
                KeySink { focus_handle, keys }
            })
        }
    });
    let letters = ('a'..='z').map(|letter| format!("ctrl-{letter}"));
    let others = ["tab", "shift-tab", "escape", "enter", "backspace", "delete", "up", "left", "home", "end", "pageup"];
    let controls = ["ctrl-[", "ctrl-]", "ctrl-\\", "ctrl-space", "alt-b", "alt-f"];
    let functions = (1..=12).map(|number| format!("f{number}"));
    let wanted: Vec<String> =
        letters.chain(others.map(String::from)).chain(controls.map(String::from)).chain(functions).collect();
    for key in &wanted {
        keys.borrow_mut().clear();
        press(cx, window, key);
        assert_eq!(keys.borrow().len(), 1, "{key} did not reach the terminal");
    }
}

#[gpui_kit::test]
fn commands_still_work_after_what_had_the_keyboard_is_gone(cx: &mut TestAppContext) {
    let (window, main) = open_main_window(cx, Chrome::CURRENT);
    // The filter field goes away with the sidebar.
    cx.update_window(window, |_, window, cx| {
        let filter = window.find_by_label("Filter ports").bounds().center();
        window.pointer_down(filter, MouseButton::Left, cx);
        window.pointer_up(filter, MouseButton::Left, cx);
    })
    .unwrap();
    press(cx, window, sidebar_shortcut());
    assert!(main.read_with(cx, |main, _| main.sidebar_hidden()));
    press(cx, window, sidebar_shortcut());
    assert!(!main.read_with(cx, |main, _| main.sidebar_hidden()));
}

#[gpui_kit::test]
fn a_window_closes_only_when_the_guard_agrees(cx: &mut TestAppContext) {
    let (window, _) = open_main_window(cx, Chrome::CURRENT);
    let agrees = Rc::new(Cell::new(false));
    cx.update(|cx| {
        let agrees = agrees.clone();
        app::set_close_guard(cx, move |_, _| agrees.get());
    });
    let close = if Os::CURRENT == Os::Mac { "cmd-w" } else { "ctrl-shift-w" };
    press(cx, window, close);
    assert_eq!(cx.windows().len(), 1);
    agrees.set(true);
    press(cx, window, close);
    assert_eq!(cx.windows().len(), 0);
}

#[gpui_kit::test]
fn menus_are_not_rebuilt_when_nothing_changed(cx: &mut TestAppContext) {
    cx.update(app::init);
    let rebuilt = Rc::new(Cell::new(0));
    let _observing = cx.update(|cx| {
        let rebuilt = rebuilt.clone();
        cx.observe_global::<actions::CurrentMenus>(move |_| rebuilt.set(rebuilt.get() + 1))
    });
    cx.update(|cx| actions::update_menus(cx, |menus| *menus = MenuState::default()));
    cx.run_until_parked();
    assert_eq!(rebuilt.get(), 0);
    cx.update(|cx| actions::update_menus(cx, |menus| menus.has_ports = true));
    cx.run_until_parked();
    assert_eq!(rebuilt.get(), 1);
}

#[gpui_kit::test]
fn how_the_window_was_left_can_be_put_back(cx: &mut TestAppContext) {
    let placement = Placement { sidebar_width: px(300.), ..Default::default() };
    let (window, main) = open_window_at(cx, placement.clone(), Chrome::CURRENT);
    let now = |cx: &mut TestAppContext| {
        cx.update_window(window, |_, window, cx| main.read(cx).placement(window, cx)).unwrap()
    };
    assert_eq!(now(cx).sidebar_width, placement.sidebar_width);
    assert!(now(cx).bounds.is_some());
    assert_eq!(now(cx).display, cx.update(|cx| cx.primary_display().unwrap().uuid().ok()));
    // The width is kept while the sidebar is hidden.
    cx.update_window(window, |_, window, cx| window.dispatch_action(Box::new(ToggleSidebar), cx)).unwrap();
    settle(cx, window);
    assert!(now(cx).sidebar_hidden);
    assert_eq!(now(cx).sidebar_width, placement.sidebar_width);
}
