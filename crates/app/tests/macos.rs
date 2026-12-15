//! What the simulated platform of the other tests cannot tell, with the real AppKit: whether the main window works in a
//! real one, and whether macOS asks the close guard before it ends the app.
//!
//! Each case is an app of its own, in a process of its own. It has no Dock icon, and its window is never shown.

fn main() {
    #[cfg(target_os = "macos")]
    mac::main();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::cell::Cell;
    use std::ffi::CStr;
    use std::fs::File;
    use std::io::{Read as _, Write as _};
    use std::os::fd::FromRawFd as _;
    use std::process::{Command, exit};
    use std::rc::Rc;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use baudfox_app::icons::AppAssets;
    use baudfox_app::main_window::{MainWindow, Placement};
    use baudfox_app::title_bar::{self, Chrome};
    use baudfox_app::workspace::{Workspace, connect};
    use baudfox_app::{app, system_quit};
    use baudfox_core::store::SettingsStore;
    use baudfox_session::SystemConnector;
    use gpui_kit::{
        App, AppContext as _, AsyncApp, Context, IntoElement, QuitMode, Render, Window, WindowOptions,
        WindowingRequest, div,
    };
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};

    const CASE: &str = "BAUDFOX_CASE";

    pub fn main() {
        match std::env::var(CASE) {
            Ok(case) if case == "talks" => talk(),
            Ok(case) => run(case == "refuses"),
            Err(_) => {
                let this = std::env::current_exe().unwrap();
                let status = Command::new(this).env(CASE, "talks").status().unwrap();
                assert!(status.success(), "the main window: {status}");
                println!("the main window opens, finds the ports and talks to a device ... ok");
                for case in ["agrees", "refuses"] {
                    let this = std::env::current_exe().unwrap();
                    let status = Command::new(this).env(CASE, case).status().unwrap();
                    assert!(status.success(), "a guard that {case}: {status}");
                    println!("a guard that {case} is asked, and followed ... ok");
                }
            }
        }
    }

    /// The app as it runs for the user, but for the hidden window and settings of its own.
    fn talk() {
        gpui_kit::application()
            .with_assets(AppAssets)
            .with_windowing(WindowingRequest::Headless)
            .with_quit_mode(QuitMode::Explicit)
            .run(|cx| {
                app::init(cx);
                cx.spawn(async move |cx| match talk_to_a_device(cx).await {
                    Ok(()) => cx.update(|cx| cx.quit()),
                    Err(error) => fail(&error),
                })
                .detach();
            });
    }

    async fn talk_to_a_device(cx: &mut AsyncApp) -> Result<(), String> {
        // SAFETY: plain calls on a descriptor that is checked first and then owned by the file.
        let (mut device, path) = unsafe {
            let fd = libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY);
            assert!(fd >= 0 && libc::grantpt(fd) == 0 && libc::unlockpt(fd) == 0);
            let path = CStr::from_ptr(libc::ptsname(fd)).to_string_lossy().into_owned();
            (File::from_raw_fd(fd), path)
        };
        let folder = tempfile::tempdir().map_err(|error| error.to_string())?;
        let store = Arc::new(SettingsStore::open(folder.path().join("settings.json")));
        let workspace = cx.update(|cx| {
            let workspace = cx.new(|cx| Workspace::new(store, Arc::new(SystemConnector), cx));
            workspace.update(cx, |workspace, cx| workspace.watch_ports(cx));
            app::use_workspace(&workspace, cx);
            workspace
        });
        let hidden = WindowOptions { show: false, focus: false, ..title_bar::window_options() };
        let shown = workspace.clone();
        let opening = cx.update(|cx| {
            gpui_kit::open_window(hidden, cx, move |window, cx| {
                cx.new(|cx| MainWindow::new(shown, &Placement::default(), Chrome::CURRENT, window, cx))
            })
        });
        let (window, _) = opening.await.map_err(|error| format!("{error:#}"))?;
        // A real Mac has ports of its own, and a virtual one may have none.
        let expected = baudfox_core::ports::available_ports().map_err(|error| error.to_string())?.len();
        until(cx, "ports", |cx| workspace.read(cx).ports().len() == expected).await?;

        let session = cx.update(|cx| workspace.update(cx, |workspace, cx| workspace.open_path(&path, cx)))?;
        cx.update(|cx| connect(&session, cx));
        until(cx, "open", |cx| session.read(cx).is_open()).await?;
        // A hidden window draws only when told to. This goes as far as the pixels, by Metal.
        let picture = window.update(cx, |_, window, cx| {
            window.draw(cx).clear(cx);
            window.render_to_image()
        });
        picture.map_err(|error| format!("{error:#}"))?.map_err(|error| format!("{error:#}"))?;
        let columns = cx.update(|cx| session.read(cx).terminal().columns());
        if columns <= 80 {
            return Err(format!("the terminal was not laid out: {columns} columns"));
        }
        device.write_all(b"hello from the board\r\n").map_err(|error| error.to_string())?;
        until(cx, "output", |cx| {
            let lines = session.read(cx).terminal().snapshot().lines;
            lines.iter().any(|line| line.text.contains("hello from the board"))
        })
        .await?;
        cx.update(|cx| session.update(cx, |session, _| session.send_line("hi")));
        let mut typed = [0; 3];
        device.read_exact(&mut typed).map_err(|error| error.to_string())?;
        if &typed == b"hi\r" { Ok(()) } else { Err(format!("the device got {typed:?}")) }
    }

    async fn until(cx: &mut AsyncApp, what: &str, done: impl Fn(&App) -> bool) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !cx.update(|cx| done(cx)) {
            if Instant::now() > deadline {
                return Err(format!("never: {what}"));
            }
            cx.background_executor().timer(Duration::from_millis(20)).await;
        }
        Ok(())
    }

    struct Nothing;

    impl Render for Nothing {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn run(refuses: bool) {
        system_quit::install();
        gpui_kit::application().with_windowing(WindowingRequest::Headless).with_quit_mode(QuitMode::Explicit).run(
            move |cx| {
                system_quit::connect(cx);
                let asked = Rc::new(Cell::new(0));
                app::set_close_guard(cx, {
                    let asked = asked.clone();
                    move |_, _| {
                        asked.set(asked.get() + 1);
                        !refuses
                    }
                });
                cx.on_app_quit({
                    let asked = asked.clone();
                    move |_| {
                        // Once by the event, and not again by `cx.quit()`.
                        if asked.get() != 1 {
                            fail(&format!("asked {} times", asked.get()));
                        }
                        async {}
                    }
                })
                .detach();
                cx.spawn(async move |cx| {
                    if let Err(error) = act(refuses, &asked, cx).await {
                        fail(&error);
                    }
                })
                .detach();
            },
        );
    }

    async fn act(refuses: bool, asked: &Cell<u32>, cx: &mut AsyncApp) -> Result<(), String> {
        let hidden = WindowOptions { show: false, focus: false, ..Default::default() };
        let window = cx.open_window(hidden, |_, cx: &mut App| cx.new(|_| Nothing));
        window.await.map_err(|error| error.to_string())?;
        quit_as_the_dock_does();
        let deadline = Instant::now() + Duration::from_secs(20);
        while asked.get() == 0 {
            if Instant::now() > deadline {
                return Err("never asked".into());
            }
            cx.background_executor().timer(Duration::from_millis(20)).await;
        }
        // Time for macOS to end the app, if it does.
        cx.background_executor().timer(Duration::from_secs(if refuses { 1 } else { 20 })).await;
        if !refuses {
            return Err("still running after the guard agreed".into());
        }
        // The user has changed their mind, and is not asked a second time.
        cx.update(|cx| cx.quit());
        cx.background_executor().timer(Duration::from_secs(20)).await;
        Err("still running after cx.quit()".into())
    }

    /// A panic would not end the process from inside AppKit.
    fn fail(message: &str) -> ! {
        eprintln!("{message}");
        exit(1)
    }

    /// Sends this process the Apple event for quitting. A process may always send itself events.
    fn quit_as_the_dock_does() {
        const CORE_EVENT: u32 = u32::from_be_bytes(*b"aevt");
        const QUIT: u32 = u32::from_be_bytes(*b"quit");
        const ANY_RETURN_ID: i16 = -1;
        const ANY_TRANSACTION: i32 = 0;
        const NO_REPLY: usize = 1;
        unsafe {
            let descriptor = class!(NSAppleEventDescriptor);
            let this: *mut AnyObject =
                msg_send![descriptor, descriptorWithProcessIdentifier: std::process::id().cast_signed()];
            let event: *mut AnyObject = msg_send![descriptor, appleEventWithEventClass: CORE_EVENT,
                eventID: QUIT, targetDescriptor: this, returnID: ANY_RETURN_ID, transactionID: ANY_TRANSACTION];
            let mut error: *mut AnyObject = std::ptr::null_mut();
            let _: *mut AnyObject =
                msg_send![event, sendEventWithOptions: NO_REPLY, timeout: 5.0f64, error: &mut error];
            if !error.is_null() {
                fail("the event could not be sent");
            }
        }
    }
}
