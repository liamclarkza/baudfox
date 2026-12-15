# Baudfox

A serial terminal for embedded engineers, on macOS, Windows and Linux. Written in Rust on [gpui-kit](https://gpui-kit.com/).

![Baudfox with a board connected, its bytes in hex, and the send bar](docs/images/dark.png)

**[The manual](docs/MANUAL.md)** has a labelled tour of the window, every setting, the keyboard shortcuts of each system, and troubleshooting.

## What it does

**Serial ports**
- Lists ports as they are plugged in, grouped by device, with chip, serial number and USB interface. Remembers each device's name and settings.
- Any baud rate, 5 to 8 data bits, parity, stop bits, RTS/CTS and XON/XOFF, the state of DTR and RTS on connecting, and delays between characters and lines.
- DTR and RTS switches and pulses, break and long break, live CTS, DSR, DCD and RI.
- Connects again when a board resets or is plugged back in. When a port is busy it names the program that has it.
- Opens any path, such as the pseudo-terminals of QEMU, Renode, socat and Zephyr's `native_sim`.

**Bluetooth LE**
- Finds devices with a UART service (Nordic, HM-10, Microchip, u-blox, or any that looks like one) and talks to them like a port. Bluetooth Classic devices that are paired appear as ports.

**Terminal**
- Xterm emulation, or no emulation with control characters shown. Find, links, up to 500,000 lines of scrollback.
- Timestamps on every line: time of day, elapsed, or since the previous line. They can be turned on after the fact.
- A hex view of both directions, a bar to send text with escapes or hex bytes, and a mode that sends whole lines.
- Text or raw logs, started by hand or for every session.

**Files**
- Sends and receives with XMODEM, YMODEM and ZMODEM, and sends text (waiting for the device's echo) or raw bytes. Receives by itself when the device runs `sz`.

## Install

Downloads are on the [releases page](https://github.com/liamclarkza/baudfox/releases). They are not signed by a developer known to Apple or Microsoft, so both systems ask before the first start.

- **macOS:** 15 or newer, on Apple silicon. Unzip and open the app; macOS refuses it once. Then press Open Anyway in System Settings › Privacy & Security. For an Intel Mac, build it as below.
- **Windows:** 10 or newer, 64-bit. Unzip and start `baudfox.exe`. If SmartScreen appears, press More info, then Run anyway.
- **Linux:** unpack and run `./install.sh`, which installs for your user only. The build is made on Ubuntu 24.04 for x86-64 and needs a system at least as new. Serial ports usually belong to a group. If yours cannot be opened, Baudfox says which one to join. Bluetooth LE needs BlueZ. A Vulkan driver is needed, as Mesa has for most hardware.

## Build

Rust 1.100 or newer. Besides that:

| System | Needs |
|---|---|
| macOS | Xcode's command line tools |
| Windows | Visual Studio Build Tools with C++ and the Windows SDK, and CMake |
| Linux | `scripts/install-linux-deps.sh` installs the packages on Debian and Ubuntu |

```bash
cargo run --release -p baudfox
```

`scripts/package.sh` puts what can be handed out in `dist/`: an app on macOS, an archive with an installer on Linux, and on Windows (from Git Bash) a zip.

On macOS use the packaged app for Bluetooth. macOS ends a program that uses Bluetooth without saying why in its bundle.

## Test

```bash
cargo test --workspace
cargo test --lib --manifest-path third_party/btleplug/Cargo.toml --target-dir target/btleplug
```

No hardware is needed: ports are tested over pseudo-terminals, Bluetooth against a made-up radio, transfers against `lrzsz` if it is installed, and the interface in windows that are not shown.

With an adapter at hand, `baudfox-cli` checks a driver from the shell. Connect TX to RX for `--loopback`:

```bash
cargo run -p baudfox-cli -- list
cargo run -p baudfox-cli -- selftest /dev/ttyUSB0 --break --loopback
```

## What is tested, and what is not

| | macOS | Linux | Windows |
|---|---|---|---|
| All tests | pass | pass | pass, on Wine |
| The app with a simulated device | works, in a hidden window | works, on X11 and Wayland | works, on Wine |
| Windows itself | | | not tried |
| A real serial adapter | not tried | not tried | not tried |
| A real Bluetooth LE device | not tried | not tried | not tried |

Wine stands in for Windows here: the Windows programs ran on it in an emulated PC, over that PC's serial ports. Wine does not show what real drivers do, that a port in use is refused, or Bluetooth. The app's window needed three stand-ins there, for a font lookup, touchpad gestures and the shader compiler.

## Where things are

| Path | What |
|---|---|
| `crates/core` | Ports, Bluetooth LE, transfers, logs and settings, without any interface |
| `crates/terminal` | The terminal's contents: emulation, scrollback, selection, search |
| `crates/session` | One device's session: connecting, getting it back, and everything that goes on while it is open |
| `crates/app` | The interface |
| `crates/cli` | `baudfox-cli` |
| `third_party/btleplug` | The Bluetooth library with fixes; its README says which |
| `packaging`, `scripts` | What each system needs to show Baudfox as an app, and the scripts that build it |

The pictures in the manual are drawn by `scripts/docs-images.sh`, without opening a window and with made-up devices. `cargo run -p baudfox --features demo --example screens` draws any screen in either theme, for looking at a change.

## Licence

[MIT](LICENSE). The libraries Baudfox is built with have licences of their own, which every download includes. `third_party/btleplug` keeps [its own](third_party/btleplug/LICENSE.md).
