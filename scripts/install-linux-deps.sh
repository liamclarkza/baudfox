#!/bin/sh
# Installs what building Baudfox needs on Debian and Ubuntu. Further package names can be given as arguments.
set -eu
sudo apt-get update
sudo apt-get install -y gcc g++ clang cmake pkg-config \
  libfontconfig-dev libwayland-dev libxkbcommon-x11-dev libx11-xcb-dev libssl-dev libzstd-dev libwebkit2gtk-4.1-dev \
  libvulkan1 mesa-vulkan-drivers libudev-dev libdbus-1-dev "$@"
