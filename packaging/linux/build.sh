#!/bin/sh
# Usage: build.sh  ->  archive and, if nfpm is installed, .deb, .rpm and
# Arch/Manjaro packages in dist/. Set VERSION to override the version.
set -e
cd "$(dirname "$0")/../.."
export BRAND="${BRAND:-audioahoy}"
python3 packaging/render.py
display=$(sed -n 's/^name=//p' "brands/$BRAND/brand.properties")
cargo build --release --locked -p soundferry
name="$display-linux-$(uname -m)"
rm -rf "dist/$name" && mkdir -p "dist/$name"
cp target/release/soundferry "dist/$name/$BRAND"
cp "target/$BRAND/install.sh" "target/$BRAND/$BRAND.desktop" LICENSE "dist/$name/"
cp "brands/$BRAND/icon.png" "dist/$name/$BRAND.png"
tar -C dist -czf "dist/$name.tar.gz" "$name"
rm -r "dist/$name"

if command -v nfpm >/dev/null; then
    case "$(uname -m)" in x86_64) ARCH=amd64 ;; aarch64) ARCH=arm64 ;; *) ARCH=$(uname -m) ;; esac
    export ARCH VERSION="${VERSION:-0.1.0}"
    for p in deb rpm archlinux; do
        nfpm package -f "target/$BRAND/nfpm.yaml" -p $p -t dist/
    done
else
    echo "nfpm not found; made only the archive (https://nfpm.goreleaser.com)"
fi
