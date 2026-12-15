//! Baudfox's look: soft, flat surfaces in pure greys with one warm accent, ember.
//!
//! [`init`] gives gpui-kit a light and a dark theme made from [`Palette`], so its components are drawn in these colours.
//! Anything the app draws itself takes its colours from [`palette`], and its sizes from the constants here.
//!
//! What the colours mean: green is connected or succeeded, ember is busy or waiting, red is an error or a recording.
//! Ember fills one main button per surface; as text it is always [`Palette::accent`], and text on it is always
//! [`Palette::on_ember`].

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme, ThemeConfig, ThemeMode};
use gpui_kit::{
    App, BorrowAppContext as _, Global, Pixels, Rgba, SharedString, Subscription, Window, WindowAppearance,
};
use gpui_kit::{font, px};

// MARK: Sizes

/// Height of buttons, pickers and fields.
pub const CONTROL: Pixels = px(28.);
/// Height of a field that is the point of its sheet.
pub const CONTROL_LARGE: Pixels = px(36.);
/// Height of the window's top bar, and of the sidebar's beside it.
pub const TOP_BAR: Pixels = px(52.);
pub const STATUS_BAR: Pixels = px(32.);
/// Height of the bar with the menus and window buttons on Windows and Linux.
pub const MENU_BAR: Pixels = px(34.);
/// From the sidebar's edges to its rows and controls.
pub const SIDEBAR_INSET: Pixels = px(8.);
/// From a row's or a bar's edges to what is seen in it, measured to the visible edge: a status dot's halo counts.
pub const ROW_INSET: Pixels = px(16.);
/// From the window's edges to the cards and controls of the content area.
pub const PAGE: Pixels = px(12.);
/// From a sheet's edges to its contents.
pub const SHEET_INSET: Pixels = px(20.);

/// Corner radii. Each is the one outside it less the padding between them, so nested corners stay concentric.
pub const RADIUS_XS: Pixels = px(6.);
pub const RADIUS_SM: Pixels = px(8.);
pub const RADIUS_MD: Pixels = px(12.);
pub const RADIUS_LG: Pixels = px(16.);

/// Text sizes.
pub const TEXT_TITLE: Pixels = px(15.);
pub const TEXT_BODY: Pixels = px(13.);
pub const TEXT_LABEL: Pixels = px(12.);
pub const TEXT_CAPTION: Pixels = px(11.);

// MARK: Colours

/// The colours of one appearance.
#[derive(Debug, PartialEq)]
pub struct Palette {
    /// The window, and the area around cards.
    pub bg: Rgba,
    /// Raised surfaces: the sidebar, cards, the terminal.
    pub bg1: Rgba,
    /// Controls at rest, and rows under the pointer.
    pub bg2: Rgba,
    /// Controls under the pointer, and selected rows.
    pub bg3: Rgba,
    pub fg: Rgba,
    pub fg1: Rgba,
    pub muted: Rgba,
    pub faint: Rgba,
    /// Hairlines are translucent, so that one rule reads the same on every surface.
    pub rule: Rgba,
    pub rule1: Rgba,
    pub ember: Rgba,
    /// Ember under the pointer.
    pub ember1: Rgba,
    pub on_ember: Rgba,
    /// Ember as text. Darker in light mode, so that it keeps its contrast.
    pub accent: Rgba,
    pub accent_dim: Rgba,
    pub warn: Rgba,
    pub warn_dim: Rgba,
    pub ok: Rgba,
    pub ok_dim: Rgba,
    /// Received bytes in the hex view: a cool counterpart to ember, which is sent bytes.
    pub received: Rgba,
    /// The chosen segment of a segmented picker.
    pub segment: Rgba,
    /// Escape sequences in the send bar: a quiet warm tint of the text colour.
    pub escape: Rgba,
    /// Selected text, in the terminal and in fields.
    pub selection: Rgba,
    /// Menus and popovers.
    pub popover: Rgba,
    /// The track of a switch that is off.
    pub switch_off: Rgba,
    /// Behind a sheet, over the window.
    pub overlay: Rgba,
    /// What the app itself says in the terminal: its text, its block, and the block's edge.
    pub notice: Rgba,
    pub notice_fill: Rgba,
    pub notice_edge: Rgba,
    /// The 16 colours a device can ask for, black to white and then bright black to bright white. Tuned to each
    /// appearance, so that yellow warnings and bright white stay readable on the terminal's background.
    pub ansi: [Rgba; 16],
}

const fn rgb(hex: u32) -> Rgba {
    rgba(hex, 1.0)
}

const fn rgba(hex: u32, alpha: f32) -> Rgba {
    Rgba {
        r: ((hex >> 16) & 0xFF) as f32 / 255.0,
        g: ((hex >> 8) & 0xFF) as f32 / 255.0,
        b: (hex & 0xFF) as f32 / 255.0,
        a: alpha,
    }
}

const fn all(hex: [u32; 16]) -> [Rgba; 16] {
    let mut colors = [rgb(0); 16];
    let mut index = 0;
    while index < 16 {
        colors[index] = rgb(hex[index]);
        index += 1;
    }
    colors
}

pub static LIGHT: Palette = Palette {
    bg: rgb(0xF8F8F8),
    bg1: rgb(0xFFFFFF),
    bg2: rgb(0xF2F2F2),
    bg3: rgb(0xE8E8E8),
    fg: rgb(0x1E1E1E),
    fg1: rgb(0x3B3B3B),
    muted: rgb(0x6B6B6B),
    faint: rgb(0x8A8A8A),
    rule: rgba(0x000000, 0.08),
    rule1: rgba(0x000000, 0.15),
    ember: rgb(0xFF6A3D),
    ember1: rgb(0xFF7F57),
    on_ember: rgb(0x141416),
    accent: rgb(0xA93C0B),
    accent_dim: rgba(0xFF6A3D, 0.14),
    warn: rgb(0xC8224A),
    warn_dim: rgba(0xC8224A, 0.10),
    ok: rgb(0x1F8A4C),
    ok_dim: rgba(0x1F8A4C, 0.12),
    received: rgb(0x1B7F8C),
    segment: rgb(0xFFFFFF),
    escape: rgb(0x8F5A43),
    selection: rgba(0xFF6A3D, 0.22),
    popover: rgb(0xFFFFFF),
    switch_off: rgb(0xD4D4D4),
    overlay: rgba(0x000000, 0.20),
    notice: rgb(0x505050),
    notice_fill: rgba(0x000000, 0.065),
    notice_edge: rgba(0x000000, 0.07),
    ansi: all([
        0x1E1E1E, 0xC4321F, 0x1F8A4C, 0x946200, 0x1B5FC4, 0xA93CB0, 0x1B7F8C, 0x8A8A8A, //
        0x6B6B6B, 0xD9442F, 0x25A05A, 0xA87000, 0x2F74DB, 0xBF4FC6, 0x2493A2, 0x3B3B3B,
    ]),
};

pub static DARK: Palette = Palette {
    bg: rgb(0x181818),
    bg1: rgb(0x1F1F1F),
    bg2: rgb(0x282828),
    bg3: rgb(0x313131),
    fg: rgb(0xE8E8E8),
    fg1: rgb(0xCCCCCC),
    muted: rgb(0x9D9D9D),
    faint: rgb(0x7A7A7A),
    rule: rgba(0xFFFFFF, 0.07),
    rule1: rgba(0xFFFFFF, 0.14),
    ember: rgb(0xFF6A3D),
    ember1: rgb(0xFF7F57),
    on_ember: rgb(0x141416),
    accent: rgb(0xFF8552),
    accent_dim: rgba(0xFF6A3D, 0.16),
    warn: rgb(0xFF5C7A),
    warn_dim: rgba(0xFF5C7A, 0.14),
    ok: rgb(0x4CC38A),
    ok_dim: rgba(0x4CC38A, 0.15),
    received: rgb(0x5CC8D6),
    segment: rgb(0x3C3C3C),
    escape: rgb(0xD9AE9C),
    selection: rgba(0xFF6A3D, 0.30),
    popover: rgb(0x262626),
    switch_off: rgb(0x4A4A4A),
    overlay: rgba(0x000000, 0.45),
    notice: rgb(0xB4B4B4),
    notice_fill: rgba(0xFFFFFF, 0.10),
    notice_edge: rgba(0xFFFFFF, 0.10),
    ansi: all([
        0x3A3A3A, 0xFF5C57, 0x4CC38A, 0xF3D64E, 0x57A5FF, 0xD783FF, 0x5CC8D6, 0xCCCCCC, //
        0x6B6B6B, 0xFF7F7A, 0x6FE0A8, 0xFFE873, 0x82BDFF, 0xE3A6FF, 0x85DCE8, 0xFFFFFF,
    ]),
};

/// The colours of the appearance the app is in. Ask for them while drawing, rather than keeping them.
pub fn palette(cx: &App) -> &'static Palette {
    if cx.theme().is_dark() { &DARK } else { &LIGHT }
}

/// The monospaced font for paths, rates, identifiers and bytes.
pub fn mono(cx: &App) -> SharedString {
    cx.theme().mono_font_family.clone()
}

/// The colours the terminal is drawn with, as a device that asks for them is told.
pub fn terminal_palette(cx: &App) -> baudfox_terminal::Palette {
    let rgb = |color: Rgba| {
        let byte = |part: f32| (part * 255.0).round() as u8;
        baudfox_terminal::Rgb(byte(color.r), byte(color.g), byte(color.b))
    };
    let palette = palette(cx);
    baudfox_terminal::Palette {
        foreground: rgb(palette.fg),
        background: rgb(palette.bg1),
        cursor: rgb(palette.ember),
        ansi: palette.ansi.map(rgb),
    }
}

// MARK: Appearance

pub use baudfox_core::store::Appearance;

struct Current {
    choice: Appearance,
    /// What the system is in, as last reported by a window.
    system: ThemeMode,
}

impl Global for Current {}

/// Installs both themes and follows the system. Call once, after `gpui_kit::init` and before opening a window.
pub fn init(cx: &mut App) {
    let mono = mono_font(cx);
    let light = Rc::new(config(&LIGHT, ThemeMode::Light, mono.clone()));
    let dark = Rc::new(config(&DARK, ThemeMode::Dark, mono));
    Theme::update(cx, |theme| {
        theme.light_theme = light;
        theme.dark_theme = dark;
    });
    cx.set_global(Current { choice: Appearance::System, system: cx.window_appearance().into() });
    apply(cx);
}

/// The appearance in use: what was last given to [`set_appearance`].
pub fn appearance(cx: &App) -> Appearance {
    cx.try_global::<Current>().map_or(Appearance::System, |current| current.choice)
}

/// Puts every window in `choice`, at once.
pub fn set_appearance(choice: Appearance, cx: &mut App) {
    cx.update_global::<Current, _>(|current, _| current.choice = choice);
    // Reaches what the system draws: the title bar's buttons, native menus and file panels. macOS only.
    cx.set_window_appearance(match choice {
        Appearance::System => None,
        Appearance::Light => Some(WindowAppearance::Light),
        Appearance::Dark => Some(WindowAppearance::Dark),
    });
    if choice == Appearance::System {
        // Until a window reports, which it does only when the system's appearance differs from the one just left.
        let system = cx.window_appearance().into();
        if cfg!(target_os = "macos") {
            cx.update_global::<Current, _>(|current, _| current.system = system);
        }
    }
    apply(cx);
}

/// Keeps the app in step with the system for as long as the window is open and the choice is [`Appearance::System`].
/// Every window of the app needs this; hold on to what it returns.
pub fn follow_system(window: &mut Window, cx: &mut App) -> Subscription {
    system_is(window.appearance(), cx);
    window.observe_window_appearance(|window, cx| system_is(window.appearance(), cx))
}

fn system_is(appearance: WindowAppearance, cx: &mut App) {
    // A window in an appearance of the user's choosing reports that one.
    if cfg!(target_os = "macos") && self::appearance(cx) != Appearance::System {
        return;
    }
    let mode = appearance.into();
    let changed = cx.update_global::<Current, _>(|current, _| std::mem::replace(&mut current.system, mode) != mode);
    if changed {
        apply(cx);
    }
}

fn apply(cx: &mut App) {
    let current = cx.global::<Current>();
    let mode = match current.choice {
        Appearance::System => current.system,
        Appearance::Light => ThemeMode::Light,
        Appearance::Dark => ThemeMode::Dark,
    };
    Theme::change(mode, None, cx);
}

// MARK: gpui-kit's theme

/// The monospaced font to use where gpui-kit's own choice for the system is not the best one, if it is there.
fn mono_font(cx: &App) -> Option<SharedString> {
    let candidates: &[&str] = if cfg!(target_os = "macos") {
        &[".AppleSystemUIFontMonospaced", "SF Mono"]
    } else if cfg!(target_os = "windows") {
        &["Cascadia Mono"]
    } else {
        &[]
    };
    // A family that is not there resolves to the same font as one that cannot be.
    let missing = cx.text_system().resolve_font(&font("Baudfox has no such font"));
    let installed = |family: &&&str| cx.text_system().resolve_font(&font(**family)) != missing;
    candidates.iter().find(installed).map(|family| SharedString::from(*family))
}

fn hex(color: Rgba) -> SharedString {
    let byte = |part: f32| (part * 255.0).round() as u8;
    format!("#{:02x}{:02x}{:02x}{:02x}", byte(color.r), byte(color.g), byte(color.b), byte(color.a)).into()
}

/// The palette as a gpui-kit theme. Colours not named here follow from the ones that are.
fn config(palette: &Palette, mode: ThemeMode, mono_font: Option<SharedString>) -> ThemeConfig {
    let mut config = ThemeConfig::default();
    config.is_default = true;
    config.name = if mode.is_dark() { "Baudfox Dark" } else { "Baudfox Light" }.into();
    config.mode = mode;
    // gpui-kit sizes its controls in units of this. At 14 they come out 28 points tall, with 12 point labels.
    config.font_size = Some(14.0);
    config.mono_font_size = Some(12.0);
    config.mono_font_family = mono_font;
    config.radius = Some(f32::from(RADIUS_SM) as usize);
    config.radius_lg = Some(f32::from(RADIUS_MD) as usize);
    config.window_radius = Some(f32::from(RADIUS_MD) as usize);

    macro_rules! colors {
        ($($field:ident: $color:expr),+ $(,)?) => { $(config.colors.$field = Some(hex($color));)+ };
    }
    colors! {
        background: palette.bg,
        foreground: palette.fg,
        border: palette.rule,
        window_border: palette.rule1,
        input: palette.rule1,
        ring: palette.ember,
        caret: palette.ember,
        selection: palette.selection,
        muted: palette.bg2,
        muted_foreground: palette.muted,
        accent: palette.bg3,
        accent_foreground: palette.fg,
        popover: palette.popover,
        popover_foreground: palette.fg,
        overlay: palette.overlay,

        primary: palette.ember,
        primary_hover: palette.ember1,
        primary_active: palette.ember,
        primary_foreground: palette.on_ember,
        secondary: palette.bg2,
        secondary_hover: palette.bg3,
        secondary_active: palette.bg3,
        secondary_foreground: palette.fg,
        button: palette.bg2,
        button_hover: palette.bg3,
        button_active: palette.bg3,
        button_foreground: palette.fg,
        button_danger: palette.bg2,
        button_danger_hover: palette.warn_dim,
        button_danger_active: palette.warn_dim,
        button_danger_foreground: palette.warn,

        danger: palette.warn,
        danger_hover: palette.warn,
        danger_active: palette.warn,
        danger_foreground: if mode.is_dark() { palette.on_ember } else { palette.bg1 },
        success: palette.ok,
        success_foreground: if mode.is_dark() { palette.on_ember } else { palette.bg1 },
        warning: palette.ember,
        warning_foreground: palette.on_ember,
        info: palette.received,
        info_foreground: if mode.is_dark() { palette.on_ember } else { palette.bg1 },
        link: palette.accent,
        link_hover: palette.accent,
        link_active: palette.accent,
        progress_bar: palette.ember,

        list: palette.bg1,
        list_hover: palette.bg2,
        list_active: palette.bg3,
        list_active_border: palette.bg3,
        list_highlight_foreground: palette.accent,
        sidebar: palette.bg1,
        sidebar_border: palette.rule,
        sidebar_accent: palette.bg3,
        tab: palette.bg2,
        tab_active: palette.segment,
        tab_bar: palette.bg2,
        tab_bar_segmented: palette.bg2,
        tab_foreground: palette.muted,
        title_bar: palette.bg,
        title_bar_border: palette.rule,
        status_bar: palette.bg,
        status_bar_border: palette.rule,
        switch: palette.switch_off,
        switch_thumb: rgb(0xFFFFFF),
        drag_border: palette.ember,
        drop_target: palette.accent_dim,
        scrollbar: rgba(0x000000, 0.0),
        scrollbar_thumb: palette.rule1,
        scrollbar_thumb_hover: palette.faint,
    }
    config
}

#[cfg(test)]
mod tests {
    use gpui_kit::{Hsla, TestAppContext};

    use super::*;

    fn close(a: Hsla, b: Rgba) -> bool {
        let a = Rgba::from(a);
        [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.a, b.a)].iter().all(|(a, b)| (a - b).abs() < 0.01)
    }

    #[gpui_kit::test]
    fn choosing_an_appearance_changes_the_components_colours_too(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            init(cx);
            for (choice, palette) in [(Appearance::Dark, &DARK), (Appearance::Light, &LIGHT)] {
                set_appearance(choice, cx);
                assert_eq!(appearance(cx), choice);
                assert_eq!(self::palette(cx), palette);
                let theme = cx.theme();
                assert!(close(theme.background, palette.bg));
                assert!(close(theme.tokens.popover.color, palette.popover));
                assert!(close(theme.button_primary, palette.ember), "ember main button in {choice:?}");
                assert!(close(theme.tokens.button_secondary.color, palette.bg2));
                assert!(close(theme.border, palette.rule), "a translucent colour keeps its alpha");
            }
        });
    }

    /// WCAG relative luminance.
    fn luminance(color: Rgba) -> f32 {
        let linear = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (a, b) = (luminance(a) + 0.05, luminance(b) + 0.05);
        a.max(b) / a.min(b)
    }

    #[test]
    fn text_is_readable_on_the_surfaces_it_is_used_on() {
        for palette in [&LIGHT, &DARK] {
            for surface in [palette.bg, palette.bg1, palette.bg2] {
                for text in [palette.fg, palette.fg1, palette.muted, palette.accent, palette.warn] {
                    assert!(contrast(text, surface) >= 4.5, "{text:?} on {surface:?}");
                }
            }
            assert!(contrast(palette.on_ember, palette.ember) >= 4.5);
        }
    }
}
