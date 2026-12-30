#!/bin/sh
# Usage: build.sh  ->  archive and, if nfpm is installed, .deb, .rpm and
# Arch/Manjaro packages in dist/. Set VERSION to override the version.
set -e
cd "$(dirname "$0")/../.."
cargo build --release --locked -p soundferry
name="SoundFerry-linux-$(uname -m)"
rm -rf "dist/$name" && mkdir -p "dist/$name"
cp target/release/soundferry packaging/linux/install.sh packaging/linux/soundferry.desktop LICENSE "dist/$name/"
cp desktop/icon.png "dist/$name/soundferry.png"
tar -C dist -czf "dist/$name.tar.gz" "$name"
rm -r "dist/$name"

if command -v nfpm >/dev/null; then
    case "$(uname -m)" in x86_64) ARCH=amd64 ;; aarch64) ARCH=arm64 ;; *) ARCH=$(uname -m) ;; esac
    export ARCH VERSION="${VERSION:-0.1.0}"
    for p in deb rpm archlinux; do
        nfpm package -f packaging/linux/nfpm.yaml -p $p -t dist/
    done
else
    echo "nfpm not found; made only the archive (https://nfpm.goreleaser.com)"
fi
