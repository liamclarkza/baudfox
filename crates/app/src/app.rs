//! Starting the app, opening its window, and ending it.

use std::rc::Rc;
use std::sync::Arc;

use baudfox_core::ports::{PortChange, available_ports};
use baudfox_core::store::SettingsStore;
use baudfox_session::SystemConnector;
use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, DisplayId, Entity, Global, Pixels, QuitMode, Size, Task, Window,
    WindowBounds, px, size,
};

use crate::actions::{self, HideApp, HideOthers, OpenSettings, Quit, SetAppearance, ShowAll};
use crate::icons::AppAssets;
use crate::launch::Launch;
use crate::main_window::{MainWindow, Placement};
use crate::settings_window;
use crate::sheets::{ask, tell};
use crate::title_bar::{self, Chrome};
use crate::workspace::{Workspace, connect};
use crate::{logging, theme};

/// The size of a window that has not been given another by the user, and the least it can be given.
pub const WINDOW_SIZE: Size<Pixels> = size(px(1180.), px(740.));
pub const MIN_WINDOW_SIZE: Size<Pixels> = size(px(900.), px(460.));

/// Runs the app until it quits. Call on the main thread.
pub fn run(launch: Launch) {
    logging::init();
    #[cfg(target_os = "macos")]
    crate::system_quit::install();
    gpui_kit::application().with_assets(AppAssets).with_quit_mode(QuitMode::LastWindowClosed).run(move |cx| {
        init(cx);
        #[cfg(target_os = "macos")]
        crate::system_quit::connect(cx);
        let store = Arc::new(SettingsStore::open_default());
        store.on_save_error(|error| log::error!("Settings were not saved: {error}"));
        let workspace = cx.new(|cx| Workspace::new(store, Arc::new(SystemConnector), cx));
        workspace.update(cx, |workspace, cx| workspace.watch_ports(cx));
        use_workspace(&workspace, cx);
        open_at_start(&launch, &workspace, cx);
        let placement = Placement::stored(&workspace.read(cx).layout());
        let opening = open_main_window(workspace.clone(), placement, cx);
        cx.spawn(async move |cx| match opening.await {
            Ok((window, _)) => cx.update(|cx| {
                guard_transfers(&workspace, window, cx);
                // The settings window alone is no reason to go on.
                cx.on_window_closed(move |cx, closed| {
                    if closed == window.window_id() {
                        cx.quit();
                    }
                })
                .detach();
                let _ = window.update(cx, |_, window, cx| report_settings(&workspace, window, cx));
            }),
            Err(error) => {
                log::error!("The window could not be opened: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
}

/// Selects and connects the port that the app was started for.
fn open_at_start(launch: &Launch, workspace: &Entity<Workspace>, cx: &mut App) {
    let Some(path) = &launch.open else { return };
    // The list of ports comes a moment later. Without it a USB port would not get its own settings.
    let ports = available_ports().unwrap_or_default();
    let session = workspace.update(cx, |workspace, cx| {
        workspace.ports_changed(PortChange { ports, added: Vec::new(), removed: Vec::new() }, cx);
        workspace.open_path(path, cx)
    });
    let session = match session {
        Ok(session) => session,
        Err(error) => return log::error!("{error}"),
    };
    if let Some(rate) = launch.baud_rate {
        session.update(cx, |session, _| session.set_baud_rate(rate));
    }
    if !launch.only_select {
        connect(&session, cx);
    }
}

/// Lets the app's own commands reach the workspace, and ends its sessions with the app.
pub fn use_workspace(workspace: &Entity<Workspace>, cx: &mut App) {
    let ending = workspace.clone();
    cx.on_app_quit(move |cx| {
        ending.update(cx, |workspace, cx| workspace.shut_down(cx));
        std::future::ready(())
    })
    .detach();
    let settings = workspace.clone();
    cx.on_action(move |_: &OpenSettings, cx| settings_window::open(&settings, cx));
    let workspace = workspace.clone();
    cx.on_action(move |SetAppearance(choice): &SetAppearance, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.update_preferences(|preferences| preferences.appearance = *choice, cx);
        });
    });
}

/// Asks before the main window closes or the app quits while a file is being transferred.
fn guard_transfers(workspace: &Entity<Workspace>, main: AnyWindowHandle, cx: &mut App) {
    let workspace = workspace.clone();
    set_close_guard(cx, move |window, cx| {
        if window.window_handle() != main || !workspace.read(cx).is_transferring(cx) {
            return true;
        }
        cx.activate(true);
        if !window.has_active_dialog(cx) {
            ask(
                "A file is being transferred",
                "Quitting now cancels it.",
                "Quit Anyway",
                |_, cx| cx.quit(),
                window,
                cx,
            );
        }
        false
    });
}

/// Says so if the settings could not be read.
fn report_settings(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    let problem = workspace.read(cx).store().load_problem().map(ToString::to_string);
    if let Some(problem) = problem {
        log::warn!("{problem}");
        tell("Saved settings could not be loaded", problem, window, cx);
    }
}

/// Sets up everything the windows rely on: components, theme, menus and shortcuts. Call once, before opening one.
pub fn init(cx: &mut App) {
    gpui_kit::init(cx);
    theme::init(cx);
    actions::init(cx);
    cx.on_action(|_: &Quit, cx| quit(cx));
    cx.on_action(|_: &HideApp, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
}

/// Opens the main window where `placement` says. If it could not be seen there, or the display is gone, it opens in the
/// middle of the main display, in the size it had.
pub fn open_main_window(
    workspace: Entity<Workspace>,
    placement: Placement,
    cx: &mut App,
) -> Task<gpui_kit::Result<(AnyWindowHandle, Entity<MainWindow>)>> {
    let (display, bounds) = where_to_open(&placement, cx);
    let options = gpui_kit::WindowOptions {
        window_bounds: Some(bounds),
        display_id: display,
        window_min_size: Some(MIN_WINDOW_SIZE),
        ..title_bar::window_options()
    };
    gpui_kit::open_window(options, cx, move |window, cx| {
        window.on_window_should_close(cx, may_close);
        cx.new(|cx| MainWindow::new(workspace, &placement, Chrome::CURRENT, window, cx))
    })
}

fn where_to_open(placement: &Placement, cx: &App) -> (Option<DisplayId>, WindowBounds) {
    if let (Some(bounds), Some(uuid)) = (placement.bounds, placement.display)
        && let Some(display) = cx.displays().into_iter().find(|display| display.uuid().is_ok_and(|its| its == uuid))
        && can_be_reached(bounds.get_bounds(), display.bounds())
    {
        return (Some(display.id()), bounds);
    }
    let size = placement.bounds.map_or(WINDOW_SIZE, |bounds| bounds.get_bounds().size.max(&MIN_WINDOW_SIZE));
    (None, WindowBounds::Windowed(Bounds::centered(None, size, cx)))
}

/// Whether enough of the window's top would be seen on the display to take hold of it.
fn can_be_reached(window: Bounds<Pixels>, display: Bounds<Pixels>) -> bool {
    let top = Bounds { size: size(window.size.width, title_bar_height()), ..window };
    let seen = display.intersect(&top);
    seen.size.width >= px(100.) && seen.size.height >= top.size.height
}

fn title_bar_height() -> Pixels {
    if Chrome::CURRENT == Chrome::Native { theme::TOP_BAR } else { theme::MENU_BAR }
}

// MARK: Ending

type Guard = Rc<dyn Fn(&mut Window, &mut App) -> bool>;

struct CloseGuard(Guard);

impl Global for CloseGuard {}

/// Sets who decides whether a window may close, or the app quit by its command. `guard` returns true to let it.
///
/// To ask the user first, as during a file transfer, open a dialog, return false, and end the app with `cx.quit()` if
/// the answer is yes. It is asked for every window, so it should let through those it is not about.
///
/// On macOS it is also asked when the app is told to quit from outside: by Quit in the Dock, by another app, or because
/// the user logs out, restarts or shuts down, which stops if it returns false. The app may be behind others then, so
/// call `cx.activate(true)` for the dialog to be seen. Windows and Linux end the app without asking when the user logs
/// out, and only `cx.on_app_quit` can be counted on, if that.
pub fn set_close_guard(cx: &mut App, guard: impl Fn(&mut Window, &mut App) -> bool + 'static) {
    cx.set_global(CloseGuard(Rc::new(guard)));
}

fn may_close(window: &mut Window, cx: &mut App) -> bool {
    let guard = cx.try_global::<CloseGuard>().map(|guard| guard.0.clone());
    guard.is_none_or(|guard| guard(window, cx))
}

/// Closes a window, if the guard agrees.
pub fn close_window(window: &mut Window, cx: &mut App) {
    if may_close(window, cx) {
        window.remove_window();
    }
}

/// Quits, if the guard agrees for every window. Cleaning up belongs in `cx.on_app_quit`, which also runs when the
/// system ends the app.
pub fn quit(cx: &mut App) {
    // Later, because the window the command came from cannot be asked while it is still handling it.
    cx.defer(|cx| {
        if may_quit(cx) {
            cx.quit();
        }
    });
}

/// Asks the guard for every window, until it refuses. Not to be called while a window is being updated.
pub(crate) fn may_quit(cx: &mut App) -> bool {
    cx.windows().into_iter().all(|window| {
        // A window that has just gone has nothing against it.
        window.update(cx, |_, window, cx| may_close(window, cx)).unwrap_or(true)
    })
}

#[cfg(test)]
mod tests {
    use gpui_kit::{TestAppContext, bounds, point};
    use uuid::Uuid;

    use super::*;

    /// The identifier of the display with this id. Those of tests are all 1920 by 1080.
    fn uuid(id: DisplayId, cx: &App) -> Uuid {
        cx.find_display(id).unwrap().uuid().unwrap()
    }

    fn left_at(x: f32, y: f32, display: Uuid) -> Placement {
        let bounds = bounds(point(px(x), px(y)), size(px(1000.), px(700.)));
        Placement { bounds: Some(WindowBounds::Windowed(bounds)), display: Some(display), ..Default::default() }
    }

    #[gpui_kit::test]
    fn the_window_returns_to_the_display_it_was_left_on(cx: &mut TestAppContext) {
        let second = DisplayId::new(2);
        cx.simulate_display_added(second, None);
        let left = cx.update(|cx| left_at(300., 200., uuid(second, cx)));
        cx.update(|cx| assert_eq!(where_to_open(&left, cx), (Some(second), left.bounds.unwrap())));

        cx.simulate_display_removed(second);
        cx.update(|cx| {
            let (display, bounds) = where_to_open(&left, cx);
            assert_eq!(display, None);
            assert_eq!(bounds.get_bounds().center(), point(px(960.), px(540.)));
            assert_eq!(bounds.get_bounds().size, left.bounds.unwrap().get_bounds().size);
        });
    }

    #[gpui_kit::test]
    fn a_window_that_could_not_be_taken_hold_of_is_brought_back(cx: &mut TestAppContext) {
        cx.update(|cx| {
            let display = cx.primary_display().unwrap().uuid().unwrap();
            for (x, y, stays) in [(-800., 0., true), (-950., 0., false), (0., 1070., false), (0., -30., false)] {
                let left = left_at(x, y, display);
                assert_eq!(where_to_open(&left, cx).1 == left.bounds.unwrap(), stays, "at {x}, {y}");
            }
            assert_eq!(where_to_open(&Placement::default(), cx).1.get_bounds().size, WINDOW_SIZE);
        });
    }
}
