//! Baudfox's interface, drawn with gpui-kit.
//!
//! - [`app`] starts the program and opens its window.
//! - [`main_window`] lays out the window: [`sidebar`], [`top_bar`], [`session_view`] and [`status_bar`].
//! - [`actions`] holds every command, its shortcut and its place in the menus, in one table.
//! - [`theme`], [`icons`] and [`widgets`] are the look that every screen is built from.
//! - [`screens`] names the screens that the screenshot tool can draw (`cargo run --example screens`).

pub mod actions;
pub mod app;
pub mod awake;
pub mod ble_sheet;
#[cfg(feature = "demo")]
pub mod demo;
pub mod find_bar;
#[cfg(feature = "demo")]
pub mod gallery;
pub mod hex_pane;
pub mod icons;
pub mod input_bars;
pub mod launch;
pub mod logging;
pub mod main_window;
#[cfg(feature = "demo")]
pub mod screens;
pub mod session_settings;
pub mod session_view;
pub mod settings_window;
pub mod sheets;
pub mod sidebar;
pub mod status_bar;
#[cfg(target_os = "macos")]
pub mod system_quit;
pub mod terminal_element;
pub mod terminal_view;
pub mod theme;
pub mod title_bar;
pub mod top_bar;
pub mod transfer_card;
pub mod transfer_sheet;
pub mod widgets;
pub mod workspace;

pub use app::run;
pub use launch::Launch;
