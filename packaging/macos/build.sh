#!/bin/sh
# Usage (on a Mac): build.sh  ->  dist/SoundFerry-macos.dmg, for Apple silicon and Intel
set -e
cd "$(dirname "$0")/../.."
export MACOSX_DEPLOYMENT_TARGET=14.2
for t in aarch64-apple-darwin x86_64-apple-darwin; do
    rustup target add $t
    cargo build --release --locked -p soundferry --target $t
done
app=dist/dmg/SoundFerry.app
rm -rf dist/dmg dist/icon.iconset && mkdir -p $app/Contents/MacOS $app/Contents/Resources dist/icon.iconset
lipo -create -output $app/Contents/MacOS/soundferry \
    target/aarch64-apple-darwin/release/soundferry target/x86_64-apple-darwin/release/soundferry
cp packaging/macos/Info.plist $app/Contents/
plutil -replace CFBundleShortVersionString -string "${VERSION:-0.1.0}" $app/Contents/Info.plist
for s in 16 32 128 256; do
    sips -z $s $s desktop/icon.png --out dist/icon.iconset/icon_${s}x${s}.png >/dev/null
    sips -z $((s * 2)) $((s * 2)) desktop/icon.png --out dist/icon.iconset/icon_${s}x${s}@2x.png >/dev/null
done
iconutil -c icns dist/icon.iconset -o $app/Contents/Resources/icon.icns
# "-" signs for this Mac only. Set CODESIGN_IDENTITY to a Developer ID to distribute.
codesign --force --sign "${CODESIGN_IDENTITY:--}" $app
ln -s /Applications dist/dmg/Applications
hdiutil create -volname SoundFerry -srcfolder dist/dmg -ov -format UDZO dist/SoundFerry-macos.dmg
