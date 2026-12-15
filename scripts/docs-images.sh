#!/bin/sh
# Draws the pictures of the manual again, with made-up devices and without opening a window. Needs macOS or Linux; the
# ones in the repository were drawn on macOS.
set -eu
cd "$(dirname "$0")/.."
out=docs/images
cargo build -p baudfox --features demo --example screens
screens=${CARGO_TARGET_DIR:-target}/debug/examples/screens

# A home folder of its own, so that the paths in the pictures are those that a user sees.
HOME=$(mktemp -d)
export HOME BAUDFOX_DEMO_HOME=1

# draw <file> <screen> [options]
draw() {
    file=$1
    screen=$2
    shift 2
    "$screens" "$screen" --theme light --as "$file" --out "$out" "$@"
}

draw main-window connected --label sidebar --label top-bar --label terminal-area --label status-bar
draw windows-and-linux drawn
draw sidebar hex-and-send-bar --crop sidebar --label rescan --label hide-sidebar --label "Filter ports" \
    --label J-Link --label "FT232R USB UART" --label "Other Ports" --label "Bluetooth LE" --label add-bluetooth
draw top-bar connected --crop top-bar --label device-name --label baud-rate --label session-settings --label break \
    --label timestamps --label transfer --label "Hex View" --label "Send Bar" --label log --label clear --label connect
draw status-bar logging --crop status-bar --label state --label input-lines --label output-lines --label log-file \
    --label byte-counts
draw hex-and-send-bar hex-and-send-bar --label terminal-area --label hex-pane --label send-bar
draw send-bar hex-and-send-bar --crop send-bar --label Text --label Hex --label "Text to send" --label escapes --label ending \
    --label sent-history --label send
draw line-input line-input
draw find find --press s --press e --press n --press s --press o --press r
draw notices notices
draw waiting waiting
draw failed failed
draw send-files send-files
draw receive-files receive-files
draw transfer transfer
draw bluetooth bluetooth --click "Motor Controller"
draw settings-line settings-line
draw settings-terminal settings-terminal
draw settings-device settings-device
draw preferences-appearance preferences-appearance
draw preferences-general preferences-general
draw preferences-logging preferences-logging
draw preferences-profiles preferences-profiles --click "Bench supply"
"$screens" hex-and-send-bar --theme dark --as dark --out "$out"
