#!/bin/sh
# Builds the app for the system this runs on and puts what is to be handed out in dist/:
#   macOS    Baudfox.app, signed for this computer only, and a zip of it
#   Linux    a tar.gz with the program, its desktop entry and icon, and install.sh
#   Windows  (from Git Bash) a zip with baudfox.exe
set -eu
cd "$(dirname "$0")/.."
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
cargo build --locked --release -p baudfox -p baudfox-cli
target=${CARGO_TARGET_DIR:-target}/release
mkdir -p dist
python=$(command -v python3 || command -v python)
"$python" scripts/third-party-licences.py "$target/THIRD-PARTY-LICENCES.txt"

case $(uname -s) in
Darwin)
    app=dist/Baudfox.app
    rm -rf "$app"
    mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
    cp "$target/baudfox" "$app/Contents/MacOS/"
    cp LICENSE "$target/THIRD-PARTY-LICENCES.txt" "$app/Contents/Resources/"
    sed "s/@VERSION@/$version/" packaging/macos/Info.plist >"$app/Contents/Info.plist"
    icons=$(mktemp -d)/Baudfox.iconset
    mkdir "$icons"
    for size in 16 32 128 256 512; do
        sips -z $size $size packaging/icon/baudfox.png --out "$icons/icon_${size}x$size.png" >/dev/null
        sips -z $((size * 2)) $((size * 2)) packaging/icon/baudfox.png --out "$icons/icon_${size}x$size@2x.png" >/dev/null
    done
    iconutil -c icns "$icons" -o "$app/Contents/Resources/Baudfox.icns"
    # Without a signature of some kind Apple silicon runs nothing, and macOS forgets what Bluetooth access was given.
    codesign --force --sign "${CODESIGN_IDENTITY:--}" "$app"
    ditto -c -k --keepParent "$app" "dist/Baudfox-$version-macos-$(uname -m).zip"
    ;;
Linux)
    name=baudfox-$version-linux-$(uname -m)
    rm -rf "dist/$name"
    mkdir -p "dist/$name"
    cp LICENSE "$target/THIRD-PARTY-LICENCES.txt" "dist/$name/"
    cp "$target/baudfox" "$target/baudfox-cli" packaging/linux/dev.baudfox.Baudfox.desktop packaging/linux/install.sh "dist/$name/"
    cp packaging/icon/baudfox.png "dist/$name/dev.baudfox.Baudfox.png"
    tar -C dist -czf "dist/$name.tar.gz" "$name"
    ;;
MINGW* | MSYS*)
    powershell -NoProfile -Command "Compress-Archive -Force -Path '$target/baudfox.exe', '$target/baudfox-cli.exe', 'LICENSE', '$target/THIRD-PARTY-LICENCES.txt' -DestinationPath 'dist/Baudfox-$version-windows-x86_64.zip'"
    ;;
esac
ls -l dist
