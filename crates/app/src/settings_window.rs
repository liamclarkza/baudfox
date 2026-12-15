//! The app's settings, in a window of their own. Changes apply at once.

use baudfox_core::logger::LogFormat;
use baudfox_core::settings::Profile;
use baudfox_core::store::{Appearance, CursorShape, Preferences};
use gpui_kit::base::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{TitleBar, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Div, Entity, FocusHandle, Focusable, FontWeight, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, PathPromptOptions, Pixels, Render, Role, SharedString,
    Size, StatefulInteractiveElement as _, Styled as _, Subscription, TextSystem, Window, WindowBounds, WindowOptions,
    div, font, px, size,
};
use uuid::Uuid;

use crate::actions::{CloseWindow, MinimizeWindow};
use crate::sheets::{Question, ask_for_text, choose_paths, folder_row, tell};
use crate::theme::{
    MENU_BAR, RADIUS_SM, RADIUS_XS, ROW_INSET, SHEET_INSET, TEXT_BODY, TEXT_CAPTION, TEXT_LABEL, mono, palette,
};
use crate::title_bar::{self, Chrome, WindowCorners, round_corners};
use crate::widgets::{
    FormRow, FormSection, NumberStepper, Picker, Pill, Segmented, Tone, button, card, danger_button, disable, form,
    switch_row, text_row,
};
use crate::workspace::Workspace;

pub const SIZE: Size<Pixels> = size(px(640.), px(570.));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Appearance,
    General,
    Logging,
    Profiles,
}

struct Open(AnyWindowHandle);

impl Global for Open {}

/// Opens the window, or brings it to the front.
pub fn open(workspace: &Entity<Workspace>, cx: &mut App) {
    if let Some(Open(window)) = cx.try_global::<Open>()
        && window.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, SIZE, cx))),
        is_resizable: false,
        ..title_bar::window_options()
    };
    let workspace = workspace.clone();
    let opening = gpui_kit::open_window(options, cx, move |window, cx| {
        window.set_window_title("Baudfox Settings");
        cx.new(|cx| SettingsWindow::new(workspace, Chrome::CURRENT, Tab::Appearance, window, cx))
    });
    cx.spawn(async move |cx| match opening.await {
        Ok((window, _)) => cx.update(|cx| cx.set_global(Open(window))),
        Err(error) => log::error!("The settings window could not be opened: {error:#}"),
    })
    .detach();
}

pub struct SettingsWindow {
    workspace: Entity<Workspace>,
    chrome: Chrome,
    focus: FocusHandle,
    tab: Tab,
    fonts: Vec<SharedString>,
    log_name: Entity<InputState>,
    profile: Option<Uuid>,
    _follow: Vec<Subscription>,
}

impl Focusable for SettingsWindow {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The installed fonts whose letters are all equally wide, by name. Opens every font there is, which can take seconds.
fn fixed_width_fonts(text: &TextSystem) -> Vec<SharedString> {
    let mut names = text.all_font_names();
    names.retain(|name| {
        let symbols = ["dings", "symbol", "emoji"].iter().any(|word| name.to_lowercase().contains(word));
        // Those that start with a point are the system's, and not for choosing.
        !symbols && !name.starts_with('.') && {
            let id = text.resolve_font(&font(SharedString::from(name.clone())));
            let width = |letter| text.advance(id, px(100.), letter).map(|advance| advance.width).ok();
            matches!((width('i'), width('W')), (Some(i), Some(w)) if (i - w).abs() < px(0.5))
        }
    });
    names.sort_by_key(|name| name.to_lowercase());
    names.dedup();
    names.into_iter().map(Into::into).collect()
}

/// What the font that comes with the system is called.
fn standard_font(cx: &App) -> SharedString {
    let name = mono(cx);
    let name = if name.starts_with(".AppleSystem") { "SF Mono".into() } else { name };
    format!("Standard ({name})").into()
}

impl SettingsWindow {
    pub fn new(
        workspace: Entity<Workspace>,
        chrome: Chrome,
        tab: Tab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let log_name = workspace.read(cx).preferences().log_file_name.clone();
        let log_name = cx.new(|cx| InputState::new(window, cx).default_value(log_name));
        let follow = vec![
            crate::theme::follow_system(window, cx),
            cx.observe(&workspace, |_, _, cx| cx.notify()),
            cx.subscribe(&log_name, |this, field, event, cx| {
                if let InputEvent::Change = event {
                    let name = field.read(cx).value().to_string();
                    this.change(cx, |preferences| preferences.log_file_name = name);
                }
            }),
        ];
        let text = cx.text_system().clone();
        cx.spawn(async move |this, cx| {
            let fonts = cx.background_spawn(async move { fixed_width_fonts(&text) }).await;
            let _ = this.update(cx, |this, cx| {
                this.fonts = fonts;
                cx.notify();
            });
        })
        .detach();
        // Until all are known, the one that is chosen.
        let chosen = workspace.read(cx).preferences().font_name.clone().map(SharedString::from);
        let fonts = chosen.into_iter().collect();
        Self { workspace, chrome, focus, tab, fonts, log_name, profile: None, _follow: follow }
    }

    fn change(&self, cx: &mut Context<Self>, change: impl FnOnce(&mut Preferences)) {
        self.workspace.update(cx, |workspace, cx| workspace.update_preferences(change, cx));
    }
}

/// Puts what a widget reports into a preference.
macro_rules! set {
    ($cx:expr, $field:ident) => {
        set!($cx, $field, |value| *value)
    };
    ($cx:expr, $field:ident, |$value:ident| $convert:expr) => {
        $cx.listener(|this, $value, _, cx| {
            let wanted = $convert;
            this.change(cx, |preferences| preferences.$field = wanted);
        })
    };
}

impl SettingsWindow {
    fn appearance(&self, cx: &Context<Self>) -> Div {
        let preferences = self.workspace.read(cx).preferences();
        let fonts = std::iter::once((None, standard_font(cx)))
            .chain(self.fonts.iter().map(|font| (Some(font.to_string()), font.clone())));
        let mut scrollbacks = vec![1_000_u32, 5_000, 10_000, 50_000, 100_000, 500_000];
        if !scrollbacks.contains(&preferences.scrollback) {
            scrollbacks.push(preferences.scrollback);
            scrollbacks.sort_unstable();
        }
        let scrollbacks = scrollbacks.into_iter().map(|lines| (lines, format!("{} lines", thousands(lines)).into()));
        let sizes = *Preferences::FONT_SIZES.start() as u32..=*Preferences::FONT_SIZES.end() as u32;
        form()
            .child(
                FormSection::new().title("Window").child(
                    FormRow::new("Appearance").child(
                        Segmented::<Appearance>::choices("appearance", preferences.appearance)
                            .label("Appearance")
                            .on_change(set!(cx, appearance)),
                    ),
                ),
            )
            .child(
                FormSection::new()
                    .title("Terminal")
                    .child(FormRow::new("Font").child(
                        Picker::new("font", fonts, preferences.font_name.clone()).on_change(set!(
                            cx,
                            font_name,
                            |name| Option::<String>::clone(name)
                        )),
                    ))
                    .child(
                        FormRow::new("Size").child(
                            NumberStepper::new("font-size", preferences.font_size.round() as u32, sizes)
                                .unit("pt")
                                .on_change(set!(cx, font_size, |size| *size as f32)),
                        ),
                    )
                    .child(
                        FormRow::new("Cursor").child(
                            Segmented::<CursorShape>::choices("cursor", preferences.cursor)
                                .label("Cursor")
                                .on_change(set!(cx, cursor)),
                        ),
                    )
                    .child(switch_row("cursor-blink", "Blink cursor", preferences.cursor_blink, set!(cx, cursor_blink)))
                    .child(switch_row(
                        "bell-sound",
                        "Play a sound for the bell character",
                        preferences.bell_sound,
                        set!(cx, bell_sound),
                    ))
                    .child(FormRow::new("Scrollback").child(
                        Picker::new("scrollback", scrollbacks, preferences.scrollback).on_change(set!(cx, scrollback)),
                    )),
            )
    }

    fn general(&self, cx: &Context<Self>) -> Div {
        let preferences = self.workspace.read(cx).preferences();
        let folder = preferences.receive_folder_or_default();
        let this = cx.weak_entity();
        let mut ports = FormSection::new().title("Ports");
        // Only macOS has ports of its own in the list.
        if cfg!(target_os = "macos") {
            ports = ports.child(
                switch_row(
                    "hide-system-ports",
                    "Hide system ports",
                    preferences.hide_system_ports,
                    set!(cx, hide_system_ports),
                )
                .detail("Bluetooth-Incoming-Port, debug-console"),
            );
        }
        form()
            .child(
                ports
                    .child(switch_row(
                        "auto-reconnect",
                        "Reconnect when a device returns",
                        preferences.auto_reconnect,
                        set!(cx, auto_reconnect),
                    ))
                    .child(switch_row(
                        "prevent-sleep",
                        "Keep the computer awake while connected",
                        preferences.prevent_sleep,
                        set!(cx, prevent_sleep),
                    )),
            )
            .child(
                FormSection::new()
                    .title("Control lines")
                    .child(
                        FormRow::new("Break duration").child(
                            NumberStepper::new(
                                "break-duration",
                                preferences.break_duration_ms,
                                Preferences::DURATIONS_MS,
                            )
                            .step(10)
                            .unit("ms")
                            .on_change(set!(cx, break_duration_ms)),
                        ),
                    )
                    .child(
                        FormRow::new("DTR/RTS pulse duration").child(
                            NumberStepper::new(
                                "pulse-duration",
                                preferences.pulse_duration_ms,
                                Preferences::DURATIONS_MS,
                            )
                            .step(10)
                            .unit("ms")
                            .on_change(set!(cx, pulse_duration_ms)),
                        ),
                    ),
            )
            .child(
                FormSection::new()
                    .title("File transfer")
                    .child(
                        switch_row(
                            "auto-zmodem",
                            "Receive ZMODEM files automatically",
                            preferences.auto_zmodem,
                            set!(cx, auto_zmodem),
                        )
                        .detail("Starts when the device runs sz"),
                    )
                    .child(folder_row(
                        "receive-folder",
                        "Save received files to",
                        &folder,
                        move |folder, cx| {
                            let _ = this.update(cx, |this, cx| {
                                this.change(cx, |preferences| preferences.receive_folder = Some(folder));
                            });
                        },
                        cx,
                    )),
            )
    }

    fn logging(&self, window: &Window, cx: &Context<Self>) -> Div {
        let preferences = self.workspace.read(cx).preferences();
        let folder = preferences.log_folder_or_default();
        let this = cx.weak_entity();
        form().child(
            FormSection::new()
                .footer(
                    "Text logs leave out colour codes, and have timestamps when the session shows them. Raw logs keep \
                     every received byte as it is.",
                )
                .child(switch_row(
                    "auto-log",
                    "Log every session automatically",
                    preferences.auto_log,
                    set!(cx, auto_log),
                ))
                .child(folder_row(
                    "log-folder",
                    "Folder",
                    &folder,
                    move |folder, cx| {
                        let _ = this.update(cx, |this, cx| {
                            this.change(cx, |preferences| preferences.log_folder = Some(folder));
                        });
                    },
                    cx,
                ))
                .child(
                    text_row("File name", &self.log_name, px(260.), window, cx)
                        .detail("With {date}, {time} and {device}"),
                )
                .child(
                    FormRow::new("Format").child(
                        Segmented::<LogFormat>::choices("log-format", preferences.log_format)
                            .label("Format")
                            .on_change(set!(cx, log_format)),
                    ),
                ),
        )
    }

    // MARK: Profiles

    fn profile_row(&self, profile: &Profile, default: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = palette(cx);
        let (id, selected, hover) = (profile.id, self.profile == Some(profile.id), palette.bg2);
        h_flex()
            .id(SharedString::from(id.to_string()))
            .test_support()
            .role(Role::Button)
            .aria_label(profile.name.clone())
            .aria_selected(selected)
            .h(px(32.))
            .px(px(10.))
            .gap(px(8.))
            .rounded(RADIUS_XS)
            .when(selected, |row| row.bg(palette.bg3))
            .when(!selected, |row| row.hover(|row| row.bg(hover)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.profile = Some(id);
                cx.notify();
            }))
            .child(div().min_w_0().truncate().text_size(TEXT_BODY).child(profile.name.clone()))
            .when(default, |row| row.child(Pill::new("Default").tone(Tone::Busy)))
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .font_family(mono(cx))
                    .text_size(TEXT_CAPTION)
                    .text_color(palette.muted)
                    .child(profile.settings.line.summary()),
            )
    }

    /// Does something to the selected profile and says what went wrong.
    fn with_profile<T, E: std::fmt::Display>(
        &self,
        act: impl FnOnce(&Workspace, Uuid) -> Result<T, E>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.profile else { return };
        let result = self.workspace.update(cx, |workspace, cx| {
            cx.notify();
            act(workspace, id).map(drop).map_err(|error| error.to_string())
        });
        if let Err(error) = result {
            tell("That did not work", error, window, cx);
        }
    }

    fn rename_profile(&self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.workspace.read(cx).store().clone();
        let Some(profile) = store.profiles().into_iter().find(|profile| Some(profile.id) == self.profile) else {
            return;
        };
        let question = Question {
            title: "Rename Profile".into(),
            placeholder: "Name".into(),
            text: profile.name.clone().into(),
            confirm: "Rename".into(),
            ..Question::default()
        };
        let workspace = self.workspace.clone();
        let rename = move |name: &str, _: &mut Window, cx: &mut App| {
            let renamed = Profile { name: name.to_owned(), ..profile.clone() };
            store.update_profile(renamed).map_err(|error| SharedString::from(error.to_string()))?;
            workspace.update(cx, |_, cx| cx.notify());
            Ok(())
        };
        ask_for_text(question, rename, window, cx);
    }

    fn import_profiles(&self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        let options =
            PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Import".into()) };
        choose_paths(
            options,
            move |paths, window, cx| {
                let Some(path) = paths.first() else { return };
                let result = std::fs::read(path).map_err(|error| error.to_string()).and_then(|file| {
                    workspace.read(cx).store().import_profiles(&file).map_err(|error| error.to_string())
                });
                workspace.update(cx, |_, cx| cx.notify());
                match result {
                    Ok(report) => {
                        tell(
                            "Profiles imported",
                            format!("{} added, {} replaced.", report.added, report.replaced),
                            window,
                            cx,
                        );
                    }
                    Err(error) => tell("The profiles could not be imported", error, window, cx),
                }
            },
            window,
            cx,
        );
    }

    fn export_profiles(&self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.workspace.read(cx).store().export_profiles();
        let folder = std::env::home_dir().unwrap_or_default();
        let answer = cx.prompt_for_new_path(&folder, Some("Baudfox Profiles.json"));
        window
            .spawn(cx, async move |cx| {
                let problem = match answer.await {
                    Ok(Ok(Some(path))) => std::fs::write(path, text).err().map(|error| error.to_string()),
                    Ok(Err(error)) => Some(format!("{error:#}")),
                    // Closed without choosing.
                    Ok(Ok(None)) | Err(_) => None,
                };
                if let Some(problem) = problem {
                    let _ = cx.update(|window, cx| tell("The profiles could not be exported", problem, window, cx));
                }
            })
            .detach();
    }

    fn profiles(&self, cx: &Context<Self>) -> Div {
        let palette = palette(cx);
        let store = self.workspace.read(cx).store().clone();
        let (profiles, default) = (store.profiles(), store.default_profile());
        let selected = profiles.iter().any(|profile| Some(profile.id) == self.profile);
        let is_default = selected && self.profile == default;
        let rows: Vec<_> = profiles
            .iter()
            .map(|profile| self.profile_row(profile, Some(profile.id) == default, cx).into_any_element())
            .collect();
        let list = card(cx).flex_1().min_h_0().rounded(RADIUS_SM).child(if rows.is_empty() {
            h_flex()
                .size_full()
                .justify_center()
                .text_size(TEXT_LABEL)
                .text_color(palette.muted)
                .child("No profiles yet. Save one in Session Settings.")
                .into_any_element()
        } else {
            div()
                .size_full()
                .overflow_y_scrollbar()
                .child(v_flex().p(px(5.)).gap(px(2.)).children(rows))
                .into_any_element()
        });
        let needs_one = |button| disable(button, !selected, cx);
        let buttons = h_flex()
            .gap(px(8.))
            .child(needs_one(button("rename-profile", "Rename…")).on_click(cx.listener(|this, _, window, cx| {
                this.rename_profile(window, cx);
            })))
            .child(needs_one(button("duplicate-profile", "Duplicate")).on_click(cx.listener(|this, _, window, cx| {
                this.with_profile(|workspace, id| workspace.store().duplicate_profile(id), window, cx);
            })))
            .child(
                needs_one(button("default-profile", if is_default { "Clear Default" } else { "Make Default" }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let set = |workspace: &Workspace, id| {
                            workspace.store().set_default_profile((!is_default).then_some(id));
                            Ok::<_, std::convert::Infallible>(())
                        };
                        this.with_profile(set, window, cx);
                    })),
            )
            .child(needs_one(danger_button("delete-profile", "Delete")).on_click(cx.listener(|this, _, window, cx| {
                let delete = |workspace: &Workspace, id| {
                    workspace.store().delete_profile(id);
                    Ok::<_, std::convert::Infallible>(())
                };
                this.with_profile(delete, window, cx);
                this.profile = None;
            })))
            .child(div().flex_1())
            .child(button("import-profiles", "Import…").on_click(cx.listener(|this, _, window, cx| {
                this.import_profiles(window, cx);
            })))
            .child(disable(button("export-profiles", "Export…"), profiles.is_empty(), cx).on_click(cx.listener(
                |this, _, window, cx| {
                    this.export_profiles(window, cx);
                },
            )));
        v_flex().size_full().px(SHEET_INSET).pb(SHEET_INSET).gap(px(12.)).child(list).child(buttons).child(
            div().px(px(2.)).text_size(TEXT_CAPTION).line_height(px(15.)).text_color(palette.muted).child(
                "New devices start with the default profile. Applying a profile copies its settings; changing the \
                 profile later does not change the device.",
            ),
        )
    }
}

/// "10,000".
fn thousands(number: u32) -> String {
    let digits = number.to_string();
    let mut text = String::new();
    for (place, digit) in digits.chars().enumerate() {
        if place > 0 && (digits.len() - place).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);
        let title =
            div().text_size(TEXT_BODY).font_weight(FontWeight::SEMIBOLD).text_color(palette.fg1).child("Settings");
        let bar = match self.chrome {
            // The whole bar's middle, whatever lies at its start.
            Chrome::Native => div()
                .relative()
                .child(title_bar::top_bar("settings-bar", self.chrome, true, px(0.), div(), window))
                .child(h_flex().absolute().inset_0().justify_center().child(title))
                .into_any_element(),
            Chrome::Drawn => TitleBar::new()
                .h(MENU_BAR)
                .pl(ROW_INSET)
                .bg(palette.bg)
                .border_color(palette.rule)
                .on_close_window(|_, window, cx| crate::app::close_window(window, cx))
                .child(title)
                .into_any_element(),
        };
        let tabs = [
            (Tab::Appearance, "Appearance"),
            (Tab::General, "General"),
            (Tab::Logging, "Logging"),
            (Tab::Profiles, "Profiles"),
        ]
        .map(|(tab, name)| (tab, SharedString::from(name)));
        let picker = Segmented::new("preferences-tab", tabs, self.tab).label("Settings of").on_change(cx.listener(
            |this, tab, _, cx| {
                this.tab = *tab;
                cx.notify();
            },
        ));
        let body = match self.tab {
            Tab::Profiles => self.profiles(cx).into_any_element(),
            tab => {
                let form = match tab {
                    Tab::Appearance => self.appearance(cx),
                    Tab::General => self.general(cx),
                    _ => self.logging(window, cx),
                };
                div()
                    .id(("preferences-body", tab as usize))
                    .size_full()
                    .overflow_y_scrollbar()
                    .child(form)
                    .into_any_element()
            }
        };
        round_corners(v_flex(), WindowCorners { top: true, bottom_left: true, bottom_right: true }, window, cx)
            .id("settings-window")
            .track_focus(&self.focus)
            .on_action(|_: &CloseWindow, window, cx| crate::app::close_window(window, cx))
            .on_action(|_: &MinimizeWindow, window, _| window.minimize_window())
            .size_full()
            .bg(palette.bg)
            .text_color(palette.fg)
            .child(bar)
            .child(
                h_flex()
                    .flex_none()
                    .justify_center()
                    .when(self.chrome == Chrome::Drawn, |tabs| tabs.pt(SHEET_INSET))
                    .pb(SHEET_INSET)
                    .child(picker),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use baudfox_core::settings::Choice as _;

    use super::*;

    #[test]
    fn thousands_are_separated() {
        assert_eq!([999, 1_000, 500_000, 1_234_567].map(thousands), ["999", "1,000", "500,000", "1,234,567"]);
    }

    #[test]
    fn every_log_format_has_a_name() {
        assert!(LogFormat::ALL.iter().all(|format| !format.label().is_empty()));
    }
}
