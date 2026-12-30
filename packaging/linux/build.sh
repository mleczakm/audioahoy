#!/bin/sh
# Usage: build.sh  ->  dist/SoundFerry-linux-<arch>.tar.gz
set -e
cd "$(dirname "$0")/../.."
cargo build --release --locked -p soundferry
name="SoundFerry-linux-$(uname -m)"
rm -rf "dist/$name" && mkdir -p "dist/$name"
cp target/release/soundferry packaging/linux/install.sh packaging/linux/soundferry.desktop "dist/$name/"
cp desktop/icon.png "dist/$name/soundferry.png"
tar -C dist -czf "dist/$name.tar.gz" "$name"
rm -r "dist/$name"
