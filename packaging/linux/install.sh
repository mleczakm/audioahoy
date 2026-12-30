#!/bin/sh
# Installs for the current user, without root.
set -e
cd "$(dirname "$0")"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm755 @slug@ "$HOME/.local/bin/@slug@"
install -Dm644 @slug@.png "$data/icons/hicolor/512x512/apps/@slug@.png"
mkdir -p "$data/applications"
sed "s|^Exec=.*|Exec=\"$HOME/.local/bin/@slug@\"|" @slug@.desktop > "$data/applications/@slug@.desktop"
command -v pactl >/dev/null || echo "Note: install 'pulseaudio-utils' (Debian, Ubuntu, Fedora) or 'libpulse' (Arch) for the virtual microphone and mute features."
echo "Installed. Open @name@ from your app menu."
