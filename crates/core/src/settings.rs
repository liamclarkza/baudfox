//! Settings of a session: how the line runs and how the terminal behaves.
//!
//! Settings files outlive versions, so reading is lenient: a missing, unknown or out-of-range value
//! becomes the default instead of making the file unreadable.

use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use uuid::Uuid;

/// Reads a field, falling back to the default when the value is not one this version understands.
fn lenient<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).unwrap_or_default())
}

/// A setting chosen from a fixed list, with the name shown for each choice.
pub trait Choice: Copy + PartialEq + 'static {
    const ALL: &'static [Self];
    fn label(self) -> &'static str;
}

/// Declares an enum that is a `Choice`. The first variant listed as default is what `Default` gives.
macro_rules! choices {
    ($(#[$meta:meta])* $name:ident, default $default:ident { $($(#[$vmeta:meta])* $variant:ident => $label:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "camelCase")]
        pub enum $name { $($(#[$vmeta])* $variant),+ }

        impl Default for $name {
            fn default() -> Self { Self::$default }
        }

        impl Choice for $name {
            const ALL: &'static [Self] = &[$(Self::$variant),+];
            fn label(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }
    };
}

// MARK: Line

choices!(DataBits, default Eight { Five => "5", Six => "6", Seven => "7", Eight => "8" });
choices!(Parity, default None { None => "None", Even => "Even", Odd => "Odd" });
choices!(StopBits, default One { One => "1", Two => "2" });
choices!(FlowControl, default None { None => "None", RtsCts => "RTS/CTS", XonXoff => "XON/XOFF" });
choices!(
    /// What to do with DTR or RTS when the port opens.
    LineStateOnOpen, default Assert {
        Assert => "Assert (on)",
        Deassert => "Deassert (off)",
        Leave => "Leave as is",
    }
);

/// How the serial line runs. Means nothing over Bluetooth LE.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LineSettings {
    #[serde(deserialize_with = "baud_rate")]
    pub baud_rate: u32,
    #[serde(deserialize_with = "lenient")]
    pub data_bits: DataBits,
    #[serde(deserialize_with = "lenient")]
    pub parity: Parity,
    #[serde(deserialize_with = "lenient")]
    pub stop_bits: StopBits,
    #[serde(deserialize_with = "lenient")]
    pub flow_control: FlowControl,
    #[serde(deserialize_with = "lenient")]
    pub dtr_on_open: LineStateOnOpen,
    #[serde(deserialize_with = "lenient")]
    pub rts_on_open: LineStateOnOpen,
    /// Delay after each character sent.
    #[serde(deserialize_with = "char_delay")]
    pub char_delay_ms: u32,
    /// Further delay after each line ending sent.
    #[serde(deserialize_with = "line_delay")]
    pub line_delay_ms: u32,
}

impl LineSettings {
    pub const DEFAULT_BAUD_RATE: u32 = 115_200;
    pub const MAX_CHAR_DELAY_MS: u32 = 1_000;
    pub const MAX_LINE_DELAY_MS: u32 = 5_000;

    /// The rates offered in menus. Any other rate can be typed.
    pub const STANDARD_BAUD_RATES: &'static [u32] = &[
        300, 600, 1_200, 2_400, 4_800, 9_600, 14_400, 19_200, 28_800, 38_400, 57_600, 115_200, 230_400, 250_000,
        460_800, 500_000, 921_600, 1_000_000, 1_500_000, 2_000_000, 3_000_000, 4_000_000,
    ];

    /// For example "115200 8N1", or "9600 7E1 RTS/CTS".
    pub fn summary(&self) -> String {
        let parity = match self.parity {
            Parity::None => 'N',
            Parity::Even => 'E',
            Parity::Odd => 'O',
        };
        let mut text = format!("{} {}{parity}{}", self.baud_rate, self.data_bits.label(), self.stop_bits.label());
        if self.flow_control != FlowControl::None {
            text.push(' ');
            text.push_str(self.flow_control.label());
        }
        text
    }
}

impl Default for LineSettings {
    fn default() -> Self {
        Self {
            baud_rate: Self::DEFAULT_BAUD_RATE,
            data_bits: DataBits::default(),
            parity: Parity::default(),
            stop_bits: StopBits::default(),
            flow_control: FlowControl::default(),
            dtr_on_open: LineStateOnOpen::default(),
            rts_on_open: LineStateOnOpen::default(),
            char_delay_ms: 0,
            line_delay_ms: 0,
        }
    }
}

fn whole_number<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<i64>, D::Error> {
    Ok(serde_json::Value::deserialize(deserializer)?.as_i64())
}

fn baud_rate<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    let rate = whole_number(deserializer)?.and_then(|n| u32::try_from(n).ok());
    Ok(rate.filter(|&n| n > 0).unwrap_or(LineSettings::DEFAULT_BAUD_RATE))
}

fn char_delay<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    Ok(whole_number(deserializer)?.unwrap_or(0).clamp(0, LineSettings::MAX_CHAR_DELAY_MS.into()) as u32)
}

fn line_delay<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u32, D::Error> {
    Ok(whole_number(deserializer)?.unwrap_or(0).clamp(0, LineSettings::MAX_LINE_DELAY_MS.into()) as u32)
}

// MARK: Terminal

choices!(Emulation, default Xterm { Xterm => "Xterm", None => "None (show control chars)" });
choices!(SendMode, default Interactive { Interactive => "Interactive", LineBuffered => "Line buffered" });
choices!(LineEnding, default Cr { Cr => "CR", Lf => "LF", Crlf => "CRLF" });
choices!(BackspaceKey, default Del { Del => "DEL (0x7F)", Bs => "BS (0x08, ^H)" });
choices!(TimestampMode, default Off {
    Off => "Off",
    Absolute => "Time of day",
    Elapsed => "Elapsed",
    Delta => "Delta (since previous line)",
});
choices!(TextEncoding, default Utf8 { Utf8 => "UTF-8", Ascii => "ASCII", Latin1 => "ISO Latin-1" });
choices!(
    /// How text of several lines is sent: at once, or a line at a time as the device echoes each one.
    TextPacing, default None { None => "None", WaitForEcho => "Wait for echo" }
);

impl LineEnding {
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::Cr => b"\r",
            Self::Lf => b"\n",
            Self::Crlf => b"\r\n",
        }
    }
}

impl BackspaceKey {
    pub fn byte(self) -> u8 {
        match self {
            Self::Del => 0x7F,
            Self::Bs => 0x08,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TerminalSettings {
    #[serde(deserialize_with = "lenient")]
    pub emulation: Emulation,
    #[serde(deserialize_with = "lenient")]
    pub send_mode: SendMode,
    #[serde(deserialize_with = "lenient")]
    pub return_key: LineEnding,
    #[serde(deserialize_with = "lenient")]
    pub backspace_key: BackspaceKey,
    /// Received: a LF without a CR also returns to the start of the line.
    #[serde(deserialize_with = "lenient_true")]
    pub lf_as_crlf: bool,
    /// Received: a CR without a LF also moves to the next line.
    #[serde(deserialize_with = "lenient")]
    pub cr_as_crlf: bool,
    #[serde(deserialize_with = "lenient")]
    pub local_echo: bool,
    #[serde(deserialize_with = "lenient")]
    pub timestamps: TimestampMode,
    #[serde(deserialize_with = "lenient")]
    pub encoding: TextEncoding,
    /// Pacing of multi-line pastes.
    #[serde(deserialize_with = "lenient")]
    pub text_pacing: TextPacing,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            emulation: Emulation::default(),
            send_mode: SendMode::default(),
            return_key: LineEnding::default(),
            backspace_key: BackspaceKey::default(),
            lf_as_crlf: true,
            cr_as_crlf: false,
            local_echo: false,
            timestamps: TimestampMode::default(),
            encoding: TextEncoding::default(),
            text_pacing: TextPacing::default(),
        }
    }
}

fn lenient_true<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    Ok(serde_json::Value::deserialize(deserializer)?.as_bool().unwrap_or(true))
}

// MARK: Session, device, profile

/// Everything that is set per device. A profile is a named copy of this.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SessionSettings {
    #[serde(deserialize_with = "lenient")]
    pub line: LineSettings,
    #[serde(deserialize_with = "lenient")]
    pub terminal: TerminalSettings,
}

/// What is remembered about a device.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeviceRecord {
    /// The user's own name for it.
    #[serde(deserialize_with = "lenient", skip_serializing_if = "Option::is_none")]
    pub friendly_name: Option<String>,
    #[serde(deserialize_with = "lenient")]
    pub settings: SessionSettings,
    /// Connect as soon as it is plugged in.
    #[serde(deserialize_with = "lenient")]
    pub auto_connect: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    #[serde(default = "Uuid::new_v4")]
    pub id: Uuid,
    pub name: String,
    #[serde(default, deserialize_with = "lenient")]
    pub settings: SessionSettings,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_names_rate_framing_and_flow_control() {
        let mut line = LineSettings::default();
        assert_eq!(line.summary(), "115200 8N1");
        line.baud_rate = 9600;
        line.data_bits = DataBits::Seven;
        line.parity = Parity::Even;
        line.flow_control = FlowControl::RtsCts;
        assert_eq!(line.summary(), "9600 7E1 RTS/CTS");
    }

    #[test]
    fn settings_survive_a_round_trip() {
        let mut settings = SessionSettings::default();
        settings.line.baud_rate = 921_600;
        settings.terminal.lf_as_crlf = false;
        settings.terminal.timestamps = TimestampMode::Delta;
        let json = serde_json::to_string(&settings).unwrap();
        assert_eq!(serde_json::from_str::<SessionSettings>(&json).unwrap(), settings);
    }

    #[test]
    fn values_from_another_version_become_defaults() {
        let json = r#"{
            "line": { "baudRate": -5, "parity": "mark", "charDelayMs": 999999, "lineDelayMs": -1, "stopBits": "two" },
            "terminal": { "emulation": "vt100", "lfAsCrlf": "yes", "encoding": "utf8", "added": 1 }
        }"#;
        let settings: SessionSettings = serde_json::from_str(json).unwrap();
        assert_eq!(settings.line.baud_rate, 115_200);
        assert_eq!(settings.line.parity, Parity::None);
        assert_eq!(settings.line.stop_bits, StopBits::Two);
        assert_eq!(settings.line.char_delay_ms, 1_000);
        assert_eq!(settings.line.line_delay_ms, 0);
        assert_eq!(settings.terminal.emulation, Emulation::Xterm);
        assert!(settings.terminal.lf_as_crlf);
    }

    #[test]
    fn a_damaged_section_does_not_lose_the_other() {
        let settings: SessionSettings =
            serde_json::from_str(r#"{ "line": 3, "terminal": { "localEcho": true } }"#).unwrap();
        assert_eq!(settings.line, LineSettings::default());
        assert!(settings.terminal.local_echo);
    }
}
