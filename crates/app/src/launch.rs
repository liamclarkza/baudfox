//! What the program is started with: a port to open at once.

const USAGE: &str = "\
Baudfox, a serial terminal

Usage: baudfox [--open <port> [--baud <rate>] [--no-connect]]

  --open <port>   selects a port and connects it: /dev/ttyUSB0, COM3, or a path that is not in the list
  --baud <rate>   its baud rate, which is remembered for the port
  --no-connect    only selects it
  --version       says which version this is";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    pub open: Option<String>,
    pub baud_rate: Option<u32>,
    pub only_select: bool,
}

impl Launch {
    /// Reads the program's arguments. The text is what to print instead of starting.
    pub fn parse(arguments: impl IntoIterator<Item = String>) -> Result<Self, String> {
        let mut launch = Self::default();
        let mut arguments = arguments.into_iter();
        while let Some(argument) = arguments.next() {
            let mut value = || arguments.next().ok_or_else(|| format!("{argument} needs a value\n\n{USAGE}"));
            match argument.as_str() {
                // The spellings with one dash are those of the first version, for macOS only.
                "--open" | "-open" => launch.open = Some(value()?),
                "--baud" | "-baud" => {
                    let rate = value()?;
                    let parsed = rate.parse().ok().filter(|rate| *rate > 0);
                    launch.baud_rate = Some(parsed.ok_or_else(|| format!("{rate} is not a baud rate"))?);
                }
                "-connect" => launch.only_select = value()?.eq_ignore_ascii_case("no"),
                "--no-connect" => launch.only_select = true,
                "--version" | "-V" => return Err(format!("Baudfox {}", env!("CARGO_PKG_VERSION"))),
                "--help" | "-h" => return Err(USAGE.into()),
                // Older versions of macOS add this when the app is opened from the Finder.
                other if other.starts_with("-psn_") => (),
                other => return Err(format!("Baudfox has no option {other}\n\n{USAGE}")),
            }
        }
        if launch.open.is_none() && (launch.baud_rate.is_some() || launch.only_select) {
            return Err(format!("--baud and --no-connect need --open\n\n{USAGE}"));
        }
        Ok(launch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(line: &str) -> Result<Launch, String> {
        Launch::parse(line.split_whitespace().map(String::from))
    }

    #[test]
    fn a_port_can_be_named_with_its_rate() {
        assert_eq!(parse(""), Ok(Launch::default()));
        let expected = Launch { open: Some("COM3".into()), baud_rate: Some(921_600), only_select: true };
        assert_eq!(parse("--open COM3 --baud 921600 --no-connect"), Ok(expected));
    }

    #[test]
    fn what_makes_no_sense_is_explained() {
        assert_eq!(parse("-open COM3 -baud 9600 -connect NO").map(|launch| launch.only_select), Ok(true));
        for line in ["--open", "--open x --baud fast", "--open x --baud 0", "--baud 9600", "--colour"] {
            assert!(parse(line).is_err(), "{line}");
        }
        assert!(parse("--version").unwrap_err().starts_with("Baudfox "));
    }
}
