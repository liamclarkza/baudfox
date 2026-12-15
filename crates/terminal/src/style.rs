//! Colours and text attributes, as a painter needs them.

use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{self, NamedColor};
pub use baudfox_core::store::CursorShape;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Color {
    /// The terminal's own foreground or background.
    #[default]
    Default,
    /// 0 to 7 are the ANSI colours, 8 to 15 their bright forms, 16 to 231 the xterm colour cube and
    /// 232 to 255 the grey ramp. [`Palette::indexed`] gives the value of any of them.
    Indexed(u8),
    Rgb(Rgb),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Underline {
    #[default]
    None,
    Single,
    Double,
    Curly,
    Dotted,
    Dashed,
}

/// How text is drawn. Colours are as the device asked for them: swapping them for `inverse` and
/// leaving out `hidden` text is up to the painter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style {
    pub foreground: Color,
    pub background: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: Underline,
    /// `None` draws the underline in the text's colour.
    pub underline_color: Option<Color>,
    pub strikeout: bool,
    pub inverse: bool,
    pub hidden: bool,
}

impl Style {
    pub(crate) fn of(cell: &Cell, colors: &Colors) -> Self {
        let flags = cell.flags;
        Self {
            foreground: resolve(cell.fg, colors),
            background: resolve(cell.bg, colors),
            bold: flags.contains(Flags::BOLD),
            dim: flags.contains(Flags::DIM),
            italic: flags.contains(Flags::ITALIC),
            underline: underline(flags),
            underline_color: cell.underline_color().map(|color| resolve(color, colors)),
            strikeout: flags.contains(Flags::STRIKEOUT),
            inverse: flags.contains(Flags::INVERSE),
            hidden: flags.contains(Flags::HIDDEN),
        }
    }
}

fn underline(flags: Flags) -> Underline {
    if !flags.intersects(Flags::ALL_UNDERLINES) {
        Underline::None
    } else if flags.contains(Flags::DOUBLE_UNDERLINE) {
        Underline::Double
    } else if flags.contains(Flags::UNDERCURL) {
        Underline::Curly
    } else if flags.contains(Flags::DOTTED_UNDERLINE) {
        Underline::Dotted
    } else if flags.contains(Flags::DASHED_UNDERLINE) {
        Underline::Dashed
    } else {
        Underline::Single
    }
}

/// A palette entry the device has redefined is given as the colour it chose.
fn resolve(color: ansi::Color, colors: &Colors) -> Color {
    let index = match color {
        ansi::Color::Spec(rgb) => return Color::Rgb(rgb.into()),
        ansi::Color::Indexed(index) => index,
        ansi::Color::Named(name) => match u8::try_from(name as usize) {
            Ok(index) => index,
            Err(_) => return Color::Default,
        },
    };
    match colors[usize::from(index)] {
        Some(rgb) => Color::Rgb(rgb.into()),
        None => Color::Indexed(index),
    }
}

impl From<ansi::Rgb> for Rgb {
    fn from(rgb: ansi::Rgb) -> Self {
        Self(rgb.r, rgb.g, rgb.b)
    }
}

impl From<Rgb> for ansi::Rgb {
    fn from(Rgb(r, g, b): Rgb) -> Self {
        Self { r, g, b }
    }
}

/// The emulator's name for a cursor shape.
pub(crate) fn emulators(shape: CursorShape) -> ansi::CursorShape {
    match shape {
        CursorShape::Block => ansi::CursorShape::Block,
        CursorShape::Underline => ansi::CursorShape::Underline,
        CursorShape::Bar => ansi::CursorShape::Beam,
    }
}

/// The colours the app draws the terminal with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub ansi: [Rgb; 16],
}

impl Palette {
    /// The value of an indexed colour.
    pub fn indexed(&self, index: u8) -> Rgb {
        const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
        match index {
            0..=15 => self.ansi[usize::from(index)],
            16..=231 => {
                let cube = usize::from(index - 16);
                Rgb(LEVELS[cube / 36], LEVELS[cube / 6 % 6], LEVELS[cube % 6])
            }
            232..=255 => {
                let grey = 8 + 10 * (index - 232);
                Rgb(grey, grey, grey)
            }
        }
    }

    /// The value of a colour as the emulator numbers them when a device asks for one.
    pub(crate) fn queried(&self, index: usize) -> Option<Rgb> {
        match index {
            0..=255 => Some(self.indexed(index as u8)),
            _ if index == NamedColor::Foreground as usize => Some(self.foreground),
            _ if index == NamedColor::Background as usize => Some(self.background),
            _ if index == NamedColor::Cursor as usize => Some(self.cursor),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indexed_colours_follow_the_xterm_cube_and_grey_ramp() {
        let palette = Palette {
            foreground: Rgb(1, 1, 1),
            background: Rgb(0, 0, 0),
            cursor: Rgb(2, 2, 2),
            ansi: [Rgb(9, 9, 9); 16],
        };
        assert_eq!(palette.indexed(3), Rgb(9, 9, 9));
        assert_eq!(palette.indexed(16), Rgb(0, 0, 0));
        assert_eq!(palette.indexed(208), Rgb(255, 135, 0));
        assert_eq!(palette.indexed(231), Rgb(255, 255, 255));
        assert_eq!(palette.indexed(232), Rgb(8, 8, 8));
        assert_eq!(palette.indexed(255), Rgb(238, 238, 238));
    }
}
