# Baudfox manual

Baudfox is a serial terminal for macOS, Windows and Linux: it talks to development boards, USB serial adapters, Bluetooth LE UART devices and virtual serial ports. This manual goes through each part of the window, every setting, and what to do when something does not work.

The pictures show made-up devices on macOS. On Windows and Linux the menus are in the window; everything else is in the same place. Shortcuts are written as on macOS, with ⌘; the ones of Windows and Linux are in [their own column](#menus-and-keyboard-shortcuts).

![The window on Windows and Linux](images/windows-and-linux.png)

- [The main window](#the-main-window)
- [Connecting](#connecting)
- [Sidebar](#sidebar)
- [Top bar](#top-bar)
- [Terminal](#terminal)
- [Status bar](#status-bar)
- [Hex view](#hex-view)
- [Send bar](#send-bar)
- [Line-buffered input](#line-buffered-input)
- [Timestamps](#timestamps)
- [Logging](#logging)
- [File transfer](#file-transfer)
- [Bluetooth](#bluetooth)
- [Session Settings](#session-settings)
- [Profiles](#profiles)
- [Settings](#settings)
- [Menus and keyboard shortcuts](#menus-and-keyboard-shortcuts)
- [Files, launch arguments and privacy](#files-launch-arguments-and-privacy)
- [Troubleshooting](#troubleshooting)
- [Known limitations](#known-limitations)

---

## The main window

![The main window with its four areas numbered](images/main-window.png)

| | Area | What it is for |
|---|---|---|
| 1 | **Sidebar** | Every serial port and remembered Bluetooth LE device. Click one to select it. |
| 2 | **Top bar** | The selected device's name, its baud rate, and the buttons that act on it. |
| 3 | **Terminal** | What the device sends, and where you type. |
| 4 | **Status bar** | Connection state, control lines, and byte counters. |

Three more areas appear when you ask for them: the [hex view](#hex-view) beside the terminal, the [send bar](#send-bar) under it, and the [line input bar](#line-buffered-input) in line-buffered mode.

Each device has its own **session**: its terminal contents, settings and connection. Selecting another device in the sidebar switches session; the one you left keeps running, and keeps logging if it was.

---

## Connecting

1. Plug the device in. It appears in the sidebar within a second.
2. Click it. The terminal shows "Disconnected" and the settings it will connect with.
3. Press **Connect** in the top bar, or ⇧⌘K.

The baud rate is the menu in the top bar; everything else about the line is in [Session Settings](#session-settings) (⌘I). Baudfox remembers each device's settings and name, so the next time you plug it in it is ready.

**If the device resets or is unplugged**, Baudfox shows "Device disconnected. Waiting for it to return…" and reconnects by itself when it comes back. Press **Stop** to give up. You can turn this off in Settings › General.

![The banner shown while waiting for a device to return](images/waiting.png)

**If the port cannot be opened**, the banner says why, with a **Retry** button. When another program has the port, the message names it.

![The banner shown when a port cannot be opened](images/failed.png)

**To connect as soon as a device is plugged in**, right-click it in the sidebar and choose *Connect Automatically When Plugged In*. The option is offered for USB devices. If you disconnect by hand, the device stays disconnected until you unplug it and plug it in again.

**Ports that are not in the list**, such as a pseudo-terminal made by QEMU, Renode, `socat` or Zephyr's `native_sim`, are opened with File › Open Device Path… (⇧⌘O). Type the path, for example `/dev/ttys004`, `/dev/pts/4` or `COM12`. If such a port goes away, Baudfox reconnects when the same path exists again, which suits a stable path such as a `socat` link. A numbered pseudo-terminal is different: the system hands its number to the next program that asks, so Baudfox shows **Retry** instead of reconnecting by itself.

---

## Sidebar

![The sidebar with its parts numbered](images/sidebar.png)

| | Part | What it does |
|---|---|---|
| 1 | **Rescan** | Looks for serial ports again. Ports normally appear by themselves; use this if one has not. Also View › Rescan Serial Ports (⌘R). |
| 2 | **Hide sidebar** | Hides the list to give the terminal the whole window. A button to bring it back appears at the left of the top bar. Also ⌃⌘S. |
| 3 | **Filter** | Type to narrow the list by name, path, chip or group. Esc clears it. |
| 4 | **Device group** | A USB device with more than one serial port, such as a debug probe, gets its own group: the product name, its serial number and chip, and one row per port (Port 1, Port 2, …). |
| 5 | **Port row** | Name on the first line; chip and path on the second. The dot at the right shows the state: green connected, orange connecting or waiting, red failed. A red record symbol means the session is logging. Rest the pointer on a row for its full path, and for the reason when it is red. Adapters with a single port are under *USB Serial*. |
| 6 | **Other Ports** | Everything else: built-in ports, paired Bluetooth Classic devices, and paths you opened by hand. |
| 7 | **Bluetooth LE** | Bluetooth LE devices you have connected to before. |
| 8 | **Add Bluetooth LE Device…** | Opens the [scanner](#bluetooth). |

Drag the sidebar's right edge to resize it.

**Right-click a row** for:

| Item | What it does |
|---|---|
| Connect / Stop / Disconnect | Same as the button in the top bar. |
| Remove from Sidebar | For a device that is no longer present: drops its row. Its saved settings stay. |
| Rename… | Gives the device a name of your own. |
| Connect Automatically When Plugged In | Opens the port whenever the device is plugged in. USB devices only. |
| Copy Device Path | Copies, for example, `/dev/cu.usbmodem1101` or `COM3`. |
| Forget This Device… | Disconnects and deletes its name and saved settings, after asking. |

On macOS, the system's own ports `Bluetooth-Incoming-Port` and `debug-console` are hidden unless you turn off *Hide system ports* in Settings › General.

---

## Top bar

![The top bar with each control numbered](images/top-bar.png)

| | Control | What it does |
|---|---|---|
| 1 | **Name and path** | The device's name and its path (for Bluetooth LE, the UART service). |
| 2 | **Baud rate** | Shows the rate and framing, for example `115200 8N1`. Pick a standard rate from 300 to 4,000,000, or *Custom…* to type any rate. Not shown for Bluetooth LE, which has no baud rate. |
| 3 | **Session Settings** | Opens [Session Settings](#session-settings) for this device (⌘I). |
| 4 | **Break** | Sends a break (⌘B). Long break and DTR/RTS pulses are in the Connection menu. |
| 5 | **Timestamps** | Chooses the [timestamp](#timestamps) shown before each line, and resets the elapsed timer. Highlighted when timestamps are on. |
| 6 | **File transfer** | *Send Files…* (⌘U) and *Receive Files…* (⇧⌘U). See [File transfer](#file-transfer). |
| 7 | **Hex view** | Shows or hides the [hex view](#hex-view) (⇧⌘H). |
| 8 | **Send bar** | Shows or hides the [send bar](#send-bar) (⇧⌘S). |
| 9 | **Log** | Starts or stops [logging](#logging) to a file (⇧⌘L). Red while logging. |
| 10 | **Clear** | Clears the screen (⌘K). Earlier output stays in the scrollback; Terminal › Clear Scrollback (⌥⌘K) removes that too. |
| 11 | **Connect / Disconnect** | Opens or closes the port (⇧⌘K). Reads **Stop** while connecting or waiting for a device. |

Break, file transfer and the control-line buttons need an open connection and are dimmed without one.

---

## Terminal

The terminal emulates an xterm, so colours, cursor movement and full-screen programs work. What you type goes straight to the device.

- **Select** with the mouse: double-click for a word or what is between brackets, triple-click for a line, with Option (Alt) for a block. Shift-click extends.
- **Copy and paste** with ⌘C and ⌘V, or right-click for a menu. On Linux the middle button pastes what was last selected. Each line of a pasted block ends with the *Return key sends* setting.
- **Find** in the output with ⌘F. It starts at the newest output; Return goes on towards older, ⇧Return back towards newer. ⌘G and ⇧⌘G do the same from the terminal. It begins with the selected text, or with what you last looked for. The buttons match case and take regular expressions.
- **Open a link** with ⌘-click (Ctrl-click). Only web addresses are links.
- **Scroll back** with the trackpad or mouse wheel, or ⇧Page Up and ⇧Page Down. The number of lines kept is set in Settings › Appearance.
- **Drop files** on the terminal to send them: the Send Files sheet opens with the files listed.
- **Clear** with ⌘K (screen) or ⌥⌘K (screen and scrollback). Terminal › Reset Terminal recovers from a device that left the terminal in a strange state.

### Events

Lines in a rounded grey block come from Baudfox, not from the device: connecting, disconnecting, a log starting, a break being sent, a transfer finishing.

![Finding text in the terminal](images/find.png)

![Events in a rounded block above device output](images/notices.png)

### Showing control characters

With *Emulation* set to *None* in Session Settings › Terminal, escape sequences are not interpreted. Control characters are drawn as small symbols (␛ for Escape, ␀ for null), which is useful when a device sends something unexpected.

---

## Status bar

![The status bar with its parts numbered](images/status-bar.png)

| | Part | What it shows |
|---|---|---|
| 1 | **State** | Green dot and the line settings when connected; otherwise Disconnected, Connecting, Waiting or Error. |
| 2 | **Input lines** | CTS, DSR, DCD and RI, lit green when the device asserts them. |
| 3 | **DTR and RTS** | Lit when asserted. Click to toggle (⇧⌘D, ⇧⌘R). |
| 4 | **Log file** | Shown while logging. Click to show the file. |
| 5 | **Byte counters** | Bytes received (↓) and sent (↑) in this session. Terminal › Reset Byte Counters zeroes them. |

For a Bluetooth LE device the control lines are replaced by the name of its UART service.

When something you asked for could not be done, such as typing while disconnected or choosing a baud rate the adapter rejects, the reason appears in red beside the counters. Click it to dismiss it.

---

## Hex view

![The terminal with the hex view and send bar open](images/hex-and-send-bar.png)

| | Area |
|---|---|
| 1 | Terminal |
| 2 | Hex pane |
| 3 | Send bar |

The hex view (⇧⌘H) shows the bytes exactly as they crossed the wire, in both directions. Each block is one burst of data: its direction (**RX** received, **TX** sent), the time it arrived, its length, then offset, hex and text columns.

- The view stays on the newest data while it is scrolled to the end. Scroll up to read something while more arrives, and back to the end to follow again.
- The **bin** button empties it. It does not affect the terminal.
- Drag its left edge to resize it. A wider view shows more bytes per row: 8, 16, 24 or 32.
- Right-click a block to copy it as hex or as text.

The view keeps the most recent 4,000 blocks.

---

## Send bar

The send bar (⇧⌘S) sends something exact: a command with a specific line ending, a control character, or raw bytes.

![The send bar with its parts numbered](images/send-bar.png)

| | Part | What it does |
|---|---|---|
| 1, 2 | **Text / Hex** | What the field holds: text with escapes, or hex bytes. |
| 3 | **Field** | Type here. Return or the Send button sends. |
| 4 | **?** | Shows the escape sequences (text mode only). |
| 5 | **Line ending** | Added to each send: none, CR, LF or CRLF. |
| 6 | **Recently sent** | The last 50 things you sent. Choose one to put it back in the field. |
| 7 | **Send** | Sends. Dimmed when the field is empty or the port is closed. |

**Text mode escapes**

| Type | Sends |
|---|---|
| `\r` `\n` `\t` | Carriage return, line feed, tab |
| `\e` `\0` | Escape (0x1B), null |
| `\x1B` | One byte, in hex |
| `\d027` | One byte, in decimal (three digits) |
| `^C` | A control character: Ctrl-C is 0x03. `^@` to `^_`, and `^?` for 0x7F |
| `\` `\^` | A literal `\` or `^` |

Escapes are tinted as you type. An unknown escape is reported under the field and nothing is sent.

**Hex mode** takes pairs of hex digits. Spaces, commas, colons, dashes and `0x` prefixes are all accepted, so `01 02 FF`, `0x01,0x02,0xFF` and `01:02:FF` send the same three bytes.

---

## Line-buffered input

In the default *Interactive* mode each key goes to the device as you press it. Some devices want a whole line at once, or do not echo. Set *Send mode* to *Line buffered* in Session Settings › Terminal and a line input bar appears under the terminal:

![The line input bar](images/line-input.png)

Type a line and press Return: the line is sent followed by the *Return key sends* ending. ↑ and ↓ step through the last 200 lines you sent. What you type in the terminal itself goes to this field too.

---

## Timestamps

The clock button in the top bar puts a timestamp before each received line.

| Mode | Shows | Example |
|---|---|---|
| Off | Nothing | |
| Time of day | The computer's clock when the line started | `[17:56:41.615]` |
| Elapsed | Seconds since you connected, or since *Reset Elapsed Timer* | `[   12.345]` |
| Delta | Seconds since the previous line started | `[+   0.012]` |

The time is taken when the first byte of a line arrives. Changing the mode redraws the lines already on screen, so you can turn timestamps on after the fact.

Timestamps take up columns in the terminal, so long lines wrap sooner with them on.

---

## Logging

While a session logs, the Log button is a red stop symbol, its row in the sidebar has a red record symbol, and the status bar shows the file's name. Click the name to show the file.

Start and stop with the Log button or ⇧⌘L. Terminal › Pause Log holds logging without closing the file; Terminal › Show Log shows the file, or the folder when nothing is being logged.

Logs go to `Baudfox Logs` in your Documents folder, named with the date, time and device. Settings › Logging changes the folder, the name and the format, and can log every session automatically.

| Format | Contents |
|---|---|
| **Text** | What the device printed, with colour codes removed and lines that the device redrew recorded once. Includes timestamps when the session shows them. The blocks of file transfers are left out. |
| **Raw bytes** | Every received byte exactly. |

Logs record what the device sends. What you type is not logged unless the device echoes it. A text log breaks lines the way the terminal does, so it follows the *Treat a lone CR as CRLF* setting.

---

## File transfer

Open the sheet from the File transfer button, with ⌘U (send) or ⇧⌘U (receive), or by dropping files on the terminal.

![The Send Files sheet](images/send-files.png)

| Protocol | Send | Receive | Use it for |
|---|---|---|---|
| **Text** | ✓ | | Pasting a file of commands into a shell or CLI, with line-ending and encoding conversion. |
| **Binary (raw)** | ✓ | | Sending a file's bytes unchanged. |
| **XMODEM** | ✓ | ✓ | Old bootloaders. One file; the receiver must be started first; no name or size is sent. |
| **YMODEM** | ✓ | ✓ | Bootloaders such as U-Boot's `loady`. Sends names and sizes; several files at once. |
| **ZMODEM** | ✓ | ✓ | `rz`/`sz` on the device. Streaming with error recovery; the fastest. Several files at once. |

**Options**

| Protocol | Option | Default | Meaning |
|---|---|---|---|
| Text | Line endings | CR | What each line ends with. |
| Text | Pacing | Wait for echo | Sends one line, waits for the device to echo it, then sends the next. *None* sends as fast as the line allows. |
| Text | Encoding | UTF-8 | UTF-8, ASCII or ISO Latin-1. |
| XMODEM send | 1K blocks | Off | XMODEM-1K. |
| XMODEM send | Finish with 128-byte blocks | On | With 1K blocks only: less padding at the end of the file. |
| XMODEM receive | Error detection | CRC-16 | Or Checksum, for very old senders. |
| XMODEM receive | Remove trailing padding | Off | Strips the 0x1A bytes XMODEM pads the last block with. |
| YMODEM send | 1K blocks | On | |
| YMODEM send | Simplified header | Off | Name and size only, as HyperTerminal sends it. |

![The Receive Files sheet](images/receive-files.png)

Received files go to your Downloads folder unless you choose another folder in the sheet or in Settings › General. An existing file is never overwritten: the new one is saved as `name (2).ext`. XMODEM does not carry a name, so those files are called `xmodem-<date>-<time>.bin`.

**While a transfer runs**, a card over the terminal shows the file, progress, speed and retries, with **Cancel**. When a receive finishes, the card offers **Show**. Quitting or closing the window during a transfer asks first.

If a transfer of several files fails or is cancelled part-way, the files that had already arrived are kept. When a ZMODEM receiver does not take a file, usually because it has one of that name, the card says so. One transfer can receive at most 256 MB.

![The transfer card](images/transfer.png)

**ZMODEM starts by itself.** When the device runs `sz`, Baudfox notices and receives without being asked. Turn this off with *Receive ZMODEM files automatically* in Settings › General. When you send with ZMODEM, Baudfox types `rz` for you so a device shell starts its receiver.

**Pasting several lines** into the terminal can be paced the same way as a text file: set *Paste pacing* to *Wait for echo* in Session Settings › Terminal.

---

## Bluetooth

### Bluetooth LE

Many Bluetooth LE modules offer a "UART service": a pair of characteristics that carry bytes each way. Baudfox connects to these directly.

1. Click **Add Bluetooth LE Device…** at the bottom of the sidebar, or press ⌥⌘B. The first time, macOS asks whether Baudfox may use Bluetooth.
2. Pick the device. Devices that advertise a UART service Baudfox knows are tagged with its name.
3. Press **Connect**, or double-click the row.

![The Bluetooth LE scanner](images/bluetooth.png)

- The bars and the number at the right are signal strength (RSSI, in dBm; closer to zero is stronger).
- **Show unnamed** lists devices that advertise no name.
- **UART service** is normally *Auto-detect*. Baudfox knows Nordic UART (NUS), HM-10 / CC254x (FFE0), Microchip Transparent UART and u-blox SPS, and otherwise uses the first service it finds with one characteristic it can write and one that notifies. Choose a service by hand if auto-detect picks the wrong one.

Once connected, the device is remembered under **Bluetooth LE** in the sidebar. If the connection drops, Baudfox reconnects when the device is back in range.

Baud rate, framing, flow control, break, DTR and RTS do not exist over Bluetooth LE, so those controls are absent or dimmed. Everything else works the same: hex view, send bar, logging, file transfer.

### Bluetooth Classic

Classic devices that offer the Serial Port Profile (HC-05 modules, for example) are paired in the system's Bluetooth settings. macOS and Windows then create a serial port for them, which appears in the sidebar under **Other Ports** like any other port. The scanner does not list them. On Linux, bind the device to a port with `rfcomm bind` first.

---

## Session Settings

Session Settings (⌘I, or the sliders button) belong to one device and are remembered for it. **Apply** saves; **Cancel** discards. **Restore Defaults** puts the Line and Terminal settings back to their defaults; it leaves the device's name alone.

### Line

![Session Settings, Line tab](images/settings-line.png)

| Setting | Default | Notes |
|---|---|---|
| Baud rate | 115200 | *Custom…* takes any rate; whether it works depends on the adapter. |
| Data bits | 8 | 5, 6, 7 or 8. |
| Parity | None | None, Even or Odd. |
| Stop bits | 1 | 1 or 2. |
| Flow control | None | None, RTS/CTS or XON/XOFF. |
| **On connect** DTR | Assert (on) | The state DTR is put in when the port opens: Assert, Deassert, or Leave as is. Boards that reset on DTR are sensitive to this. |
| **On connect** RTS | Assert (on) | The same for RTS. |
| Delay after each character | 0 ms | Slows sending for devices that drop characters. 0 to 1000 ms. |
| Delay after each line | 0 ms | 0 to 5000 ms. |

For a Bluetooth LE device this tab is called **Bluetooth** and shows the device's identifier and UART service instead.

### Terminal

![Session Settings, Terminal tab](images/settings-terminal.png)

| Setting | Default | Notes |
|---|---|---|
| Emulation | Xterm | Xterm also covers VT100. *None (show control chars)* draws control characters as symbols. |
| Send mode | Interactive | *Line buffered* adds the [line input bar](#line-buffered-input). |
| Return key sends | CR | CR, LF or CRLF. |
| Backspace key sends | DEL (0x7F) | Or BS (0x08, ^H), for devices that expect backspace. |
| Text encoding | UTF-8 | UTF-8, ASCII or ISO Latin-1, for what is received and for what you type, paste or send as text. A character the encoding cannot hold is sent as `?`. |
| Timestamps | Off | Same as the clock button. |
| Treat a lone LF as CRLF | On | For devices that end lines with LF only. Without it each line starts where the last one ended. |
| Treat a lone CR as CRLF | Off | For devices that end lines with CR only. |
| Local echo | Off | Shows what you type, for devices that do not echo. |
| Paste pacing | None | *Wait for echo* sends a multi-line paste one line at a time. |

### Device

![Session Settings, Device tab](images/settings-device.png)

| Setting | Notes |
|---|---|
| Name | Your own name for the device. Leave empty to use the automatic one. |
| Connect automatically when plugged in | Off by default. |
| Device information | Path, product, manufacturer, chip, VID:PID, serial number, interface, socket, and the identifier Baudfox files this device's settings under. Each value can be selected and copied. |

Settings follow a device to any USB socket if it has a serial number. A device without one is remembered by the socket it is plugged into.

---

## Profiles

A profile is a named set of Session Settings, for example "Router console, 9600" or "ESP32 bootloader".

- **Save one**: Session Settings › Profiles › *Save These Settings as a Profile…*
- **Use one**: Session Settings › Profiles, choose it, then Apply. The settings are copied to the device; changing the profile later does not change the device.
- **Manage them** in Settings › Profiles: rename, duplicate, delete, and choose a **default**. A device Baudfox has not seen before starts with the default profile.
- **Share them** with Export… and Import… (a JSON file). Profiles exported by the earlier macOS-only Baudfox can be imported too. Importing a profile with the same name as one you have replaces it.

![Settings, Profiles tab](images/preferences-profiles.png)

---

## Settings

Settings… (⌘,), in the Baudfox menu or on Windows and Linux in the File menu, holds what applies to every device.

### Appearance

![Settings, Appearance tab](images/preferences-appearance.png)

| Setting | Default | Notes |
|---|---|---|
| Appearance | System | System, Light or Dark. Also View › Appearance. |
| Font | Standard | The system's own fixed-width font, or any other that is installed. |
| Size | 13 pt | 8 to 32. |
| Cursor | Block | Block, Underline or Bar. |
| Blink cursor | On | |
| Play a sound for the bell character | On | |
| Scrollback | 10,000 lines | 1,000 to 500,000. More lines use more memory. |

### General

![Settings, General tab](images/preferences-general.png)

| Setting | Default | Notes |
|---|---|---|
| Hide system ports | On | macOS only. Hides `Bluetooth-Incoming-Port` and `debug-console`. |
| Reconnect when a device returns | On | |
| Keep the computer awake while connected | Off | Prevents idle sleep while any session is open. |
| Break duration | 250 ms | 10 to 5000. |
| DTR/RTS pulse duration | 100 ms | For Connection › Pulse DTR and Pulse RTS. |
| Receive ZMODEM files automatically | On | Starts when the device runs `sz`. |
| Save received files to | Downloads | |

### Logging

![Settings, Logging tab](images/preferences-logging.png)

| Setting | Default | Notes |
|---|---|---|
| Log every session automatically | Off | Starts a log each time a device connects. |
| Folder | Baudfox Logs, in Documents | |
| File name | `{date} {time} {device}.log` | `{date}`, `{time}` and `{device}` are replaced. |
| Format | Text | Text or Raw bytes; see [Logging](#logging). |

---

## Menus and keyboard shortcuts

| Command | macOS | Windows, Linux |
|---|---|---|
| **File** · Open Device Path… | ⇧⌘O | Ctrl+Shift+O |
| Bluetooth LE Devices… | ⌥⌘B | Ctrl+Shift+P |
| Send Files… | ⌘U | Ctrl+Shift+Y |
| Receive Files… | ⇧⌘U | Ctrl+Shift+Z |
| Settings… (on macOS in the Baudfox menu) | ⌘, | Ctrl+, |
| Close Window | ⌘W | Ctrl+Shift+W |
| Quit | ⌘Q | Ctrl+Shift+Q |
| **Edit** · Copy, Paste, Select All | ⌘C, ⌘V, ⌘A | Ctrl+Shift+C, V, A; also Ctrl+Insert, Shift+Insert |
| Find › Find… | ⌘F | Ctrl+Shift+F |
| Find › Find Next, Find Previous | ⌘G, ⇧⌘G | Ctrl+Shift+G, Ctrl+Shift+H |
| Find › Use Selection for Find | ⌘E | Ctrl+Shift+J |
| **View** · Show / Hide Sidebar | ⌃⌘S | Ctrl+Shift+M |
| Rescan Serial Ports | ⌘R | Ctrl+F5 |
| Select Next Port, Select Previous Port | ⌘], ⌘[ | Ctrl+Page Down, Ctrl+Page Up |
| Appearance › Match System, Light, Dark | | |
| Full Screen | ⌃⌘F | Ctrl+Shift+F11 |
| **Connection** · Connect / Stop / Disconnect | ⇧⌘K | Ctrl+Shift+N |
| Send Break | ⌘B | Ctrl+Shift+B |
| Send Long Break (3.5 s, DTR low) | ⇧⌘B | Ctrl+Alt+Shift+B |
| Set / Clear DTR | ⇧⌘D | Ctrl+Shift+D |
| Set / Clear RTS | ⇧⌘R | Ctrl+Shift+R |
| Pulse DTR, Pulse RTS | | |
| **Terminal** · Session Settings… | ⌘I | Ctrl+Shift+I |
| Show / Hide Send Bar | ⇧⌘S | Ctrl+Shift+S |
| Show / Hide Hex View | ⇧⌘H | Ctrl+Shift+X |
| Timestamps › Off, Time of day, Elapsed, Delta, Reset Elapsed Timer | | |
| Clear Screen | ⌘K | Ctrl+Shift+K |
| Clear Scrollback | ⌥⌘K | Ctrl+Shift+Delete |
| Reset Terminal, Reset Byte Counters | | |
| Start / Stop Log | ⇧⌘L | Ctrl+Shift+L |
| Pause / Resume Log, Show Log | | |

Elsewhere: ⌘Return (Ctrl+Enter) sends from the send bar; ↑ and ↓ recall lines in the line input bar; Esc clears the sidebar filter and closes the find bar; Return is the main button of every sheet and Esc cancels it.

No Control key and no plain key is taken away from the device. That is why shortcuts on Windows and Linux have Shift in them, as in other terminals.

---

## Files, launch arguments and privacy

**What Baudfox writes**

| What | macOS | Windows | Linux |
|---|---|---|---|
| Settings, devices and profiles | `~/Library/Application Support/dev.baudfox.Baudfox/settings.json` | `%APPDATA%\baudfox\Baudfox\config\settings.json` | `~/.config/baudfox/settings.json` |
| Its own messages, at most 2 MB | `~/Library/Logs/Baudfox` | `%LOCALAPPDATA%\baudfox\Baudfox\data` | `~/.local/share/baudfox` |
| Logs, if you start one | Documents, in `Baudfox Logs` | the same | the same |
| Received files | Downloads | the same | the same |

If the settings file is damaged, Baudfox keeps it under another name beside the original, starts with default settings, and tells you.

**Launch arguments**

```bash
baudfox --open /dev/ttyUSB0 --baud 921600
open -a Baudfox --args --open /dev/cu.usbserial-1234      # macOS, for the packaged app
```

| Argument | Effect |
|---|---|
| `--open <port>` | Selects and connects a port. |
| `--baud <rate>` | Sets that port's baud rate, which is remembered for the device. |
| `--no-connect` | Selects the port without connecting. |

The first version's `-open`, `-baud` and `-connect NO` work too.

**Privacy.** Baudfox makes no network connections and collects nothing. It does not check for updates; new versions are on the project's Releases page. On macOS it runs `lsof` to name the program that has a busy port, and on Linux `systemd-inhibit` if you asked it to keep the computer awake.

---

## Troubleshooting

**My device is not in the sidebar.**
Press Rescan (⌘R). Try another cable: many USB cables carry power only. Some adapters need a driver from the chip's maker, on Windows above all. For a virtual port, use File › Open Device Path…. If it is one of macOS's own ports, turn off *Hide system ports* in Settings › General.

**Permission is denied (Linux).**
Serial ports belong to a group, `dialout` on Debian, Ubuntu and Fedora and `uucp` on Arch. The message says which, and how to join it. Log out and in again afterwards.

**The port is busy.**
Another program has the port: `screen`, `minicom`, an IDE's serial monitor, or a flashing tool. The message names it when it can, which Windows does not allow. On Linux, ModemManager may be probing a device that was just plugged in: wait a few seconds. Close it there and press Retry.

**The output is garbage.**
The baud rate is wrong far more often than anything else. Then check data bits and parity in Session Settings › Line, and Text encoding in the Terminal tab.

**Each line starts where the last one ended, like a staircase.**
The device ends lines with LF only. Turn on *Treat a lone LF as CRLF* (it is on by default).

**Lines overwrite each other.**
The device ends lines with CR only. Turn on *Treat a lone CR as CRLF*.

**Every line is double-spaced.**
Some devices send CR CR LF. With *Treat a lone CR as CRLF* on, the first CR becomes a line of its own. Turn it off.

**Lines break in the middle.**
The terminal is a grid a fixed number of characters wide, and a line longer than that continues on the next row. The width is set by the terminal's size: widen the window, hide the hex view or the sidebar, or turn timestamps off. If the output is binary rather than text, the breaks are bytes that happen to be line feeds; use the hex view to read it.

**I see what I type twice, or not at all.**
Twice: turn off *Local echo*. Not at all: the device does not echo, so turn it on, or use *Line buffered* mode.

**Backspace prints `^H` or does nothing.**
Change *Backspace key sends* in Session Settings › Terminal.

**The board resets when I connect.**
Many boards reset when DTR or RTS changes. Try *Leave as is* or *Deassert* for DTR and RTS under *On connect* in Session Settings › Line.

**No Bluetooth LE devices are listed.**
On macOS, check that Baudfox is allowed in System Settings › Privacy & Security › Bluetooth. On Linux, BlueZ has to be installed and running. A device connected to a phone or another computer usually stops advertising. Turn on *Show unnamed*.

**A file transfer does not start.**
For XMODEM and YMODEM, start the receiver on the device first. Check that both ends use the same protocol and block size. Software flow control (XON/XOFF) corrupts binary transfers; turn it off.

---

## Known limitations

- The terminal's width cannot be fixed and there is no switch to stop long lines wrapping.
- *Connect Automatically When Plugged In* applies to USB devices only.
- The port lists cannot be moved through with the arrow keys; use ⌘] and ⌘[ for the sidebar.
- Screen readers cannot read the terminal's contents.
- The interface is in English only.
- Changing timestamps, encoding or emulation lays the whole scrollback out again. With 500,000 lines that takes about a second.
- The settings of the earlier macOS-only Baudfox are not taken over. Export its profiles and import them here.
- This version has not been tried with real serial adapters or Bluetooth devices yet, and its window has not been tried on Windows itself, only on Wine, which stands in for it.
