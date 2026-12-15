//! The pieces every screen is made of, in Baudfox's look.
//!
//! Each is a gpui-kit component dressed with [`crate::theme`]. Those that are plain functions return the component
//! itself, so that everything it can do (`.tooltip`, `.disabled`, `.on_click`, `.dropdown_menu`) is still there.
//! Those that are types keep no state: give them the value to show and a callback for the value wanted.

mod button;
mod form;
mod picker;
mod sheet;
mod status;
mod stepper;
mod surface;

pub use button::*;
pub use form::*;
pub use picker::*;
pub use sheet::*;
pub use status::*;
pub use stepper::*;
pub use surface::*;

use std::rc::Rc;

use gpui_kit::{App, Window};

/// What a widget calls with the value the user asked for.
type OnChange<T> = Rc<dyn Fn(&T, &mut Window, &mut App)>;

/// What a widget calls when it is pressed.
pub type OnPress = Rc<dyn Fn(&gpui_kit::ClickEvent, &mut Window, &mut App)>;
