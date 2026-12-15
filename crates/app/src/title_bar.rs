//! The window's own title bar, in the form each system expects.
//!
//! On macOS the window's buttons lie over the top left corner of the content, and the app's top bars take the place of
//! a title bar. Windows and Linux get a slim bar of their own over the content, with the menus at its start and the
//! window's buttons at its end.

use gpui_kit::base::{ObservedElement, TestSupportExt as _};
use gpui_kit::component::menu::AppMenuBar;
use gpui_kit::component::{TitleBar, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Div, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, Point,
    Render, Stateful, Styled as _, Subscription, TitlebarOptions, Window, WindowDecorations, WindowOptions, div, point,
    px, rems,
};

use crate::actions::{CloseWindow, CurrentMenus, Os, ToggleFullScreen};
use crate::icons::Symbol;
use crate::theme::{MENU_BAR, ROW_INSET, TOP_BAR, palette};
use crate::widgets::{command, icon_button};

/// Who draws the window's buttons and menus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chrome {
    /// The system does: macOS.
    Native,
    /// We do: Windows and Linux.
    Drawn,
}

impl Chrome {
    pub const CURRENT: Self = if matches!(Os::CURRENT, Os::Mac) { Self::Native } else { Self::Drawn };
}

/// Where the first of macOS's three window buttons goes: as far from the window's side as from its top, which centres
/// the buttons, 14 points tall, in the top bar.
const WINDOW_BUTTONS: Point<Pixels> = point(px(19.), px(19.));

/// What the window's buttons take of the start of the bar they lie over, with the space after them.
const ROOM_FOR_WINDOW_BUTTONS: Pixels = px(92.);

/// Options common to all our windows: no title bar from the system, and dragging left to our own.
pub fn window_options() -> WindowOptions {
    WindowOptions {
        titlebar: Some(TitlebarOptions {
            title: Some("Baudfox".into()),
            appears_transparent: true,
            traffic_light_position: Some(WINDOW_BUTTONS),
        }),
        // Not every Linux desktop grants this. One that does not draws its own title bar, and ours leaves out its
        // buttons.
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("dev.baudfox.Baudfox".into()),
        ..TitleBar::window_options()
    }
}

/// A bar 52 points tall at the top of a pane, which moves the window when dragged and enlarges it on a double click.
/// Controls in it work as anywhere else. Add children from its start to its end.
///
/// `under_window_buttons` is for the bar in the window's top left corner, which has to leave room for them on macOS.
pub fn top_bar(
    id: &'static str,
    chrome: Chrome,
    under_window_buttons: bool,
    inset: Pixels,
    content: impl IntoElement,
    window: &Window,
) -> ObservedElement<Stateful<Div>> {
    let make_room = under_window_buttons && chrome == Chrome::Native && !window.is_fullscreen();
    div().id(id).test_support().flex_none().w_full().child(
        TitleBar::new()
            .window_controls(false)
            .h(TOP_BAR)
            .pl(if make_room { ROOM_FOR_WINDOW_BUTTONS } else { inset })
            .pr(inset)
            .border_b_0()
            .bg(gpui_kit::transparent_black())
            // Without a width of its own it takes what there is, and what does not fit is the content's to shorten.
            .child(keep_presses(div().h_full().w_0().min_w_0().flex_1().ml(-full_screen_inset(window)).child(content))),
    )
}

/// Keeps a press that a control in a title bar has answered from going on to the window.
///
/// The bar is a caption to Windows, which moves the window by a press there unless told that the press is dealt with, and
/// then does not say when the button was let go: no control would ever be clicked. gpui-component's buttons mark the
/// press as answered, but let it through.
fn keep_presses(content: Div) -> Div {
    content.on_mouse_down(MouseButton::Left, |_, window, cx| {
        if window.default_prevented() {
            cx.stop_propagation();
        }
    })
}

/// What gpui-component puts before the contents of a title bar in full screen on Linux, over and above the padding it is
/// given. Nothing else moves in full screen, so this is taken back.
fn full_screen_inset(window: &Window) -> Pixels {
    let inset = if Os::CURRENT == Os::Linux && window.is_fullscreen() { 0.75 } else { 0. };
    rems(inset).to_pixels(window.rem_size())
}

/// The bar over the content on Windows and Linux: the menus, and the window's buttons or, in full screen, our own for
/// leaving it and for closing the window.
pub struct MenuBar {
    menus: Entity<AppMenuBar>,
    _follow_menus: Subscription,
}

impl MenuBar {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let menus = AppMenuBar::new(cx);
        let follow = cx.observe_global::<CurrentMenus>(|this, cx| this.menus.update(cx, AppMenuBar::reload));
        Self { menus, _follow_menus: follow }
    }
}

impl Render for MenuBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = palette(cx);
        // In full screen gpui-component's buttons do nothing on Windows, where the system itself would press them, and
        // on Linux there is nothing to restore. What is wanted then is the way back.
        let full_screen = window.is_fullscreen();
        TitleBar::new()
            .h(MENU_BAR)
            .window_controls(!full_screen)
            // The first menu's name starts 16 points in, like the sidebar's headings: its button has the rest.
            .pl(ROW_INSET - px(5.25))
            // Our own buttons have 9.5 points around the cross; the window's fill the corner.
            .pr(if full_screen { ROW_INSET - px(9.5) } else { px(0.) })
            .bg(palette.bg)
            .border_color(palette.rule)
            // Closing with the button asks what closing in any other way does.
            .on_close_window(|_, window, cx| crate::app::close_window(window, cx))
            .child(div().h_full().min_w_0().ml(-full_screen_inset(window)).child(self.menus.clone()))
            .when(full_screen, |bar| {
                let leave = icon_button("leave-full-screen", Symbol::LeaveFullScreen, cx);
                let close = icon_button("close-window", Symbol::Close, cx);
                bar.child(div().flex_1()).child(
                    h_flex()
                        .flex_none()
                        .gap(px(4.))
                        .child(command(leave, "Exit Full Screen", ToggleFullScreen))
                        .child(command(close, "Close Window", CloseWindow)),
                )
            })
    }
}

/// The corners of the window that a pane fills, for [`round_corners`].
#[derive(Clone, Copy, Default)]
pub struct WindowCorners {
    pub top: bool,
    pub bottom_left: bool,
    pub bottom_right: bool,
}

/// Rounds a pane where it meets the corners of a window that draws its own frame. gpui does not clip panes to them.
pub fn round_corners(pane: Div, at: WindowCorners, window: &Window, cx: &App) -> Div {
    let radii = gpui_kit::component::window_corner_radii(window, cx);
    pane.when(at.top, |pane| pane.rounded_tl(radii.top_left).rounded_tr(radii.top_right))
        .when(at.bottom_left, |pane| pane.rounded_bl(radii.bottom_left))
        .when(at.bottom_right, |pane| pane.rounded_br(radii.bottom_right))
}
