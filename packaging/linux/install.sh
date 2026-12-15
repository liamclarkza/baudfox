#!/bin/sh
# Installs Baudfox for this user, in ~/.local. Run it from the unpacked folder.
set -eu
cd "$(dirname "$0")"
data=${XDG_DATA_HOME:-$HOME/.local/share}
install -Dm755 baudfox "$HOME/.local/bin/baudfox"
install -Dm755 baudfox-cli "$HOME/.local/bin/baudfox-cli"
install -Dm644 dev.baudfox.Baudfox.png "$data/icons/hicolor/1024x1024/apps/dev.baudfox.Baudfox.png"
mkdir -p "$data/applications"
# With its full path, as desktops do not all look in ~/.local/bin.
sed "s|^Exec=.*|Exec=$HOME/.local/bin/baudfox|" dev.baudfox.Baudfox.desktop >"$data/applications/dev.baudfox.Baudfox.desktop"
echo "Installed. Serial ports usually belong to the group dialout (uucp on Arch). If yours cannot be opened, run"
echo "    sudo usermod -aG dialout $(id -un)"
echo "and log in again."
