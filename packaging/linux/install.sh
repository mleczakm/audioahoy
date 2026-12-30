#!/bin/sh
# Installs for the current user, without root.
set -e
cd "$(dirname "$0")"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
install -Dm755 soundferry "$HOME/.local/bin/soundferry"
install -Dm644 soundferry.png "$data/icons/hicolor/512x512/apps/soundferry.png"
mkdir -p "$data/applications"
sed "s|^Exec=.*|Exec=\"$HOME/.local/bin/soundferry\"|" soundferry.desktop > "$data/applications/soundferry.desktop"
command -v pactl >/dev/null || echo "Note: install 'pulseaudio-utils' (Debian, Ubuntu, Fedora) or 'libpulse' (Arch) for the virtual microphone and mute features."
echo "Installed. Open SoundFerry from your app menu."
