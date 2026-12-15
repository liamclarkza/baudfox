//! The icons, named for what they stand for in Baudfox, and the asset source that serves them.
//!
//! Most are from the Lucide set that gpui-kit carries; a few are drawn for Baudfox, in `assets/icons`.

use std::borrow::Cow;

use gpui_kit::assets::{Assets, IconName, IconNamed, icon_assets};
use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{AssetSource, Result, SharedString, px};

macro_rules! symbols {
    ($($(#[$doc:meta])* $symbol:ident => $icon:ident),+ $(,)?) => {
        /// An icon by its meaning. Goes wherever gpui-kit takes an icon: `Button::new(..).icon(Symbol::Break)`.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Symbol {
            $($(#[$doc])* $symbol,)+
            /// The Bluetooth mark, for everything that is Bluetooth, Classic or LE.
            Bluetooth,
            /// A port on a USB device.
            Usb,
            Connect,
            Disconnect,
        }

        impl Symbol {
            pub const ALL: &'static [Self] =
                &[$(Self::$symbol,)+ Self::Bluetooth, Self::Usb, Self::Connect, Self::Disconnect];
        }

        impl IconNamed for Symbol {
            fn path(self) -> SharedString {
                match self {
                    $(Self::$symbol => IconName::$icon.path(),)+
                    Self::Bluetooth => BLUETOOTH.0.into(),
                    Self::Usb => USB.0.into(),
                    Self::Connect => CONNECT.0.into(),
                    Self::Disconnect => DISCONNECT.0.into(),
                }
            }
        }

        // gpui-kit embeds only the icons its own components draw; these come on top.
        icon_assets!(LucideIcons, [$($icon),+]);
    };
}

symbols! {
    SessionSettings => SlidersHorizontal,
    Break => Zap,
    Timestamps => Clock,
    Transfer => ArrowUpDown,
    SendFile => FileUp,
    ReceiveFile => FileDown,
    HexView => Hash,
    SendBar => Send,
    StartLog => CircleDot,
    StopLog => CircleStop,
    PauseLog => CirclePause,
    ClearScreen => Eraser,
    Remove => Trash,
    Refresh => RotateCw,
    Sidebar => PanelLeft,
    LeaveFullScreen => Minimize,
    /// A port that is neither USB nor Bluetooth: built in, virtual, or opened by its path.
    Port => SquareTerminal,
    NoPorts => Cable,
    Search => Search,
    Clear => CircleX,
    Close => X,
    Warning => TriangleAlert,
    Info => Info,
    Help => CircleQuestionMark,
    History => RotateCcwClock,
    Received => ArrowDown,
    Sent => ArrowUp,
    Prompt => ChevronRight,
    More => Ellipsis,
    Folder => Folder,
    Rename => Pencil,
    Copy => Copy,
    Decrease => Minus,
    Increase => Plus,
    Check => Check,
    MatchCase => CaseSensitive,
    Regex => Regex,
    Up => ChevronUp,
    Down => ChevronDown,
    File => File,
    Failed => CircleX,
    Done => CircleCheck,
}

impl Symbol {
    /// The icon at the size buttons and rows use.
    pub fn icon(self) -> Icon {
        self.sized(15.0)
    }

    /// The icon in a square of `points` a side.
    pub fn sized(self, points: f32) -> Icon {
        Icon::new(self).with_size(px(points))
    }
}

type OwnIcon = (&'static str, &'static [u8]);
const BLUETOOTH: OwnIcon = ("icons/baudfox-bluetooth.svg", include_bytes!("../assets/icons/baudfox-bluetooth.svg"));
const USB: OwnIcon = ("icons/baudfox-usb.svg", include_bytes!("../assets/icons/baudfox-usb.svg"));
const CONNECT: OwnIcon = ("icons/baudfox-connect.svg", include_bytes!("../assets/icons/baudfox-connect.svg"));
const DISCONNECT: OwnIcon = ("icons/baudfox-disconnect.svg", include_bytes!("../assets/icons/baudfox-disconnect.svg"));

const OWN: [OwnIcon; 4] = [BLUETOOTH, USB, CONNECT, DISCONNECT];

/// Everything the app draws that is not code: its own icons, the Lucide ones in use, and gpui-kit's.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = OWN.iter().find(|(own, _)| *own == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        match LucideIcons.load(path)? {
            Some(bytes) => Ok(Some(bytes)),
            None => Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = Assets.list(path)?;
        paths.extend(LucideIcons.list(path)?);
        paths.extend(OWN.iter().map(|(own, _)| SharedString::from(*own)));
        paths.retain(|found| found.starts_with(path));
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_symbol_can_be_loaded() {
        for symbol in Symbol::ALL {
            let svg = AppAssets.load(&symbol.path()).unwrap().unwrap_or_default();
            assert!(String::from_utf8_lossy(&svg).contains("<svg"), "{symbol:?} has no picture");
        }
    }
}
