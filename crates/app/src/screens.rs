//! The screens that can be drawn without opening a window, by name, for `cargo run --example screens`.
//!
//! Add an entry to [`SCREENS`] for every new sheet or state worth looking at. Screens must not touch a device, the
//! network or the user's settings: they show made-up values.

use baudfox_core::settings::{LineEnding, SendMode, TimestampMode};
use baudfox_core::transfer::{TransferOptions, TransferProtocol};
use baudfox_core::transport::TransportError;
use baudfox_session::{Direction, Session, TransferRequest};
use gpui_kit::{AnyView, App, AppContext as _, Entity, Pixels, Size, Window, px, size};

use crate::app::{MIN_WINDOW_SIZE, WINDOW_SIZE};
use crate::ble_sheet::BleSheet;
use crate::demo::{self, ADAPTER, BOOT_LOG, DEBUGGER, Demo};
use crate::gallery::Gallery;
use crate::main_window::{MainWindow, Placement};
use crate::session_settings::Tab;
use crate::settings_window::{self, SettingsWindow};
use crate::title_bar::Chrome;
use crate::widgets::open_sheet;
use crate::workspace::Panes;

pub struct Screen {
    pub name: &'static str,
    pub size: Size<Pixels>,
    pub build: fn(&mut Window, &mut App) -> AnyView,
}

/// A window on the demo with the adapter connected and its board started, after `then` has been at it.
///
/// `then` runs once the port is open.
macro_rules! connected {
    ($name:literal, $size:expr, |$demo:ident, $main:ident, $window:ident, $cx:ident| $then:expr) => {
        Screen {
            name: $name,
            size: $size,
            build: |window, cx| {
                fn then($demo: &Demo, $main: &Entity<MainWindow>, $window: &mut Window, $cx: &mut App) {
                    let _ = ($demo, $main, &$window, &$cx);
                    $then
                }
                let demo = Demo::new(cx);
                demo.connect(ADAPTER, cx);
                once_open(demo, Placement::default(), Chrome::Native, then, window, cx)
            },
        }
    };
}

type Then = fn(&Demo, &Entity<MainWindow>, &mut Window, &mut App);

fn once_open(
    demo: Demo,
    placement: Placement,
    chrome: Chrome,
    then: Then,
    window: &mut Window,
    cx: &mut App,
) -> AnyView {
    let main = cx.new(|cx| MainWindow::new(demo.workspace.clone(), &placement, chrome, window, cx));
    let shown = main.clone();
    window
        .spawn(cx, async move |cx| {
            while !demo.device(ADAPTER).is_open() {
                cx.background_executor().timer(std::time::Duration::from_millis(10)).await;
            }
            demo.device(ADAPTER).send(BOOT_LOG.as_bytes());
            let _ = cx.update(|window, cx| then(&demo, &shown, window, cx));
        })
        .detach();
    main.into()
}

fn session(demo: &Demo, cx: &mut App, act: impl FnOnce(&mut Session)) {
    if let Some(session) = demo.workspace.read(cx).selected_session().cloned() {
        session.update(cx, |session, cx| {
            act(session);
            cx.notify();
        });
    }
}

/// A window on the demo with nothing connected.
fn closed(placement: Placement, chrome: Chrome, select: Option<&str>, window: &mut Window, cx: &mut App) -> AnyView {
    let demo = Demo::new(cx);
    if let Some(path) = select {
        let identity = demo::ports().iter().find(|port| port.path == path).map(|port| port.identity());
        demo.workspace.update(cx, |workspace, cx| workspace.select(&identity.unwrap_or_default(), cx));
    }
    cx.new(|cx| MainWindow::new(demo.workspace.clone(), &placement, chrome, window, cx)).into()
}

fn settings(tab: settings_window::Tab, chrome: Chrome, window: &mut Window, cx: &mut App) -> AnyView {
    let demo = Demo::new(cx);
    let store = demo.workspace.read(cx).store().clone();
    let bench = store.save_profile("Bench supply", demo_settings(9600)).ok();
    let _ = store.save_profile("Bootloader", demo_settings(921_600));
    store.set_default_profile(bench.map(|profile| profile.id));
    cx.new(|cx| SettingsWindow::new(demo.workspace, chrome, tab, window, cx)).into()
}

fn demo_settings(baud_rate: u32) -> baudfox_core::settings::SessionSettings {
    let mut settings = baudfox_core::settings::SessionSettings::default();
    settings.line.baud_rate = baud_rate;
    settings
}

pub static SCREENS: &[Screen] = &[
    Screen {
        name: "gallery",
        size: size(px(1000.), px(1030.)),
        build: |window, cx| cx.new(|cx| Gallery::new(window, cx)).into(),
    },
    Screen {
        name: "start",
        size: WINDOW_SIZE,
        build: |window, cx| closed(Placement::default(), Chrome::Native, None, window, cx),
    },
    Screen {
        name: "no-ports",
        size: WINDOW_SIZE,
        build: |window, cx| {
            let demo = Demo::without_ports(cx);
            let placement = Placement::default();
            cx.new(|cx| MainWindow::new(demo.workspace, &placement, Chrome::Native, window, cx)).into()
        },
    },
    Screen {
        name: "selected",
        size: WINDOW_SIZE,
        build: |window, cx| closed(Placement::default(), Chrome::Native, Some(DEBUGGER), window, cx),
    },
    connected!("connected", WINDOW_SIZE, |demo, main, window, cx| {}),
    connected!("smallest", MIN_WINDOW_SIZE, |demo, main, window, cx| {}),
    connected!("smallest-without-sidebar", MIN_WINDOW_SIZE, |demo, main, window, cx| {
        window.dispatch_action(Box::new(crate::actions::ToggleSidebar), cx);
    }),
    connected!("notices", WINDOW_SIZE, |demo, main, window, cx| {
        session(demo, cx, |session| {
            session.send_break(false);
            session.send_break(true);
            session.set_baud_rate(921_600);
            session.notice(
                "Received a file with a name so long that this message has to go on in a second row, as the window \
                 is not wide enough for it: calibration-data-of-the-weather-station-on-the-roof.bin (1.2 MB, 88 KB/s) \
                 in ~/Downloads",
            );
        });
        demo.device(ADAPTER).send(b"\r\nback to what the device says\r\n");
    }),
    // More of them than fit, so that their block begins above what is in view.
    connected!("notices-scrolled", WINDOW_SIZE, |demo, main, window, cx| {
        session(demo, cx, |session| {
            for number in 1..=60 {
                session.notice(&format!("Message {number} of 60, all in one block"));
            }
        });
    }),
    connected!("hex-and-send-bar", WINDOW_SIZE, |demo, main, window, cx| {
        demo.workspace.update(cx, |workspace, cx| {
            workspace.change_panes(|panes| *panes = Panes { hex: true, send_bar: true }, cx);
        });
        session(demo, cx, |session| {
            let _ = session.send_string("status\\r", false, None);
            session.start_log();
        });
        demo.device(ADAPTER).send(b"status\r\n\x1b[32mtemperature 21.4 C, humidity 48 %\x1b[0m\r\n");
        let view = main.read(cx).session_view().map(|view| view.read(cx).send_bar().clone());
        let item = baudfox_session::SentItem { text: "AT+NAME=roof\\r\\n^C\\q".into(), hex: false };
        if let Some(bar) = view {
            bar.update(cx, |bar, cx| bar.fill(&item, window, cx));
        }
    }),
    connected!("line-input", WINDOW_SIZE, |demo, main, window, cx| {
        session(demo, cx, |session| {
            let mut settings = session.settings().clone();
            settings.terminal.send_mode = SendMode::LineBuffered;
            settings.terminal.return_key = LineEnding::Crlf;
            settings.terminal.timestamps = TimestampMode::Absolute;
            session.update_settings(settings);
        });
    }),
    connected!("logging", WINDOW_SIZE, |demo, main, window, cx| {
        session(demo, cx, Session::start_log);
    }),
    connected!("find", WINDOW_SIZE, |demo, main, window, cx| {
        let terminal = main.read(cx).session_view().map(|view| view.read(cx).terminal().clone());
        if let Some(terminal) = terminal {
            terminal.update(cx, |terminal, cx| terminal.find(&crate::actions::Find, window, cx));
        }
    }),
    connected!("waiting", WINDOW_SIZE, |demo, main, window, cx| demo.device(ADAPTER).unplug()),
    Screen {
        name: "failed",
        size: WINDOW_SIZE,
        build: |window, cx| {
            let demo = Demo::new(cx);
            demo.device(ADAPTER).fail_to_open(TransportError::Busy(
                "/dev/cu.usbserial-A50285BI is in use by screen (process 4711). Close it there and try again.".into(),
            ));
            demo.connect(ADAPTER, cx);
            let placement = Placement::default();
            cx.new(|cx| MainWindow::new(demo.workspace, &placement, Chrome::Native, window, cx)).into()
        },
    },
    connected!("transfer", WINDOW_SIZE, |demo, main, window, cx| {
        session(demo, cx, |session| {
            let file = std::env::temp_dir().join("baudfox-demo-firmware.bin");
            let _ = std::fs::write(&file, vec![0x55; 300_000]);
            session.start_transfer(
                TransferProtocol::Ymodem,
                TransferRequest::Send(vec![file]),
                TransferOptions::default(),
            );
        });
    }),
    connected!("transfer-failed", WINDOW_SIZE, |demo, main, window, cx| {
        session(demo, cx, |session| {
            session.start_transfer(
                TransferProtocol::Ymodem,
                TransferRequest::Send(vec!["/nowhere/firmware.bin".into()]),
                TransferOptions::default(),
            );
        });
    }),
    connected!("send-files", WINDOW_SIZE, |demo, main, window, cx| {
        let folder = std::env::temp_dir();
        let files = ["firmware.bin", "calibration.csv"].map(|name| folder.join(name));
        for (file, size) in files.iter().zip([483_328, 2_190]) {
            let _ = std::fs::write(file, vec![0; size]);
        }
        main.update(cx, |main, cx| main.transfer(Direction::Sent, files.to_vec(), window, cx));
    }),
    connected!("receive-files", WINDOW_SIZE, |demo, main, window, cx| {
        main.update(cx, |main, cx| main.transfer(Direction::Received, Vec::new(), window, cx));
    }),
    connected!("settings-line", WINDOW_SIZE, |demo, main, window, cx| {
        main.update(cx, |main, cx| main.session_settings(Tab::Connection, window, cx));
    }),
    connected!("settings-terminal", WINDOW_SIZE, |demo, main, window, cx| {
        main.update(cx, |main, cx| main.session_settings(Tab::Terminal, window, cx));
    }),
    connected!("settings-device", WINDOW_SIZE, |demo, main, window, cx| {
        main.update(cx, |main, cx| main.session_settings(Tab::Device, window, cx));
    }),
    connected!("rename", WINDOW_SIZE, |demo, main, window, cx| {
        let identity = demo.workspace.read(cx).selection().unwrap_or_default().to_owned();
        main.update(cx, |main, cx| main.rename(identity, window, cx));
    }),
    connected!("forget", WINDOW_SIZE, |demo, main, window, cx| {
        let identity = demo.workspace.read(cx).selection().unwrap_or_default().to_owned();
        main.update(cx, |main, cx| main.forget(identity, window, cx));
    }),
    connected!("open-path", WINDOW_SIZE, |demo, main, window, cx| {
        window.dispatch_action(Box::new(crate::actions::OpenDevicePath), cx);
    }),
    connected!("bluetooth", WINDOW_SIZE, |demo, main, window, cx| {
        let sheet = cx.new(|_| BleSheet::showing(demo.workspace.clone(), demo::discoveries()));
        open_sheet(&sheet, px(600.), window, cx);
    }),
    Screen {
        name: "preferences-appearance",
        size: settings_window::SIZE,
        build: |window, cx| settings(settings_window::Tab::Appearance, Chrome::Native, window, cx),
    },
    Screen {
        name: "preferences-general",
        size: settings_window::SIZE,
        build: |window, cx| settings(settings_window::Tab::General, Chrome::Native, window, cx),
    },
    Screen {
        name: "preferences-logging",
        size: settings_window::SIZE,
        build: |window, cx| settings(settings_window::Tab::Logging, Chrome::Native, window, cx),
    },
    Screen {
        name: "preferences-profiles",
        size: settings_window::SIZE,
        build: |window, cx| settings(settings_window::Tab::Profiles, Chrome::Native, window, cx),
    },
    // As on Windows and Linux. The window's buttons themselves are there only when drawn on those.
    Screen {
        name: "drawn",
        size: WINDOW_SIZE,
        build: |window, cx| {
            let demo = Demo::new(cx);
            demo.connect(ADAPTER, cx);
            once_open(demo, Placement::default(), Chrome::Drawn, |_, _, _, _| (), window, cx)
        },
    },
    Screen {
        name: "drawn-full-screen",
        size: WINDOW_SIZE,
        build: |window, cx| {
            window.toggle_fullscreen();
            closed(Placement::default(), Chrome::Drawn, None, window, cx)
        },
    },
    Screen {
        name: "drawn-preferences",
        size: settings_window::SIZE,
        build: |window, cx| settings(settings_window::Tab::Appearance, Chrome::Drawn, window, cx),
    },
];
