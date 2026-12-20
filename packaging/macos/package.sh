#!/usr/bin/env bash
# Builds rust-pane.app (universal: Apple Silicon + Intel) from the two
# release builds and packs it into dist/ as .dmg and .zip.
#
# Needs (macOS): both builds done first
#   cargo build --release --target aarch64-apple-darwin
#   cargo build --release --target x86_64-apple-darwin
# Usage: packaging/macos/package.sh 0.1.0
set -euo pipefail

version="${1:?usage: package.sh VERSION}"
root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

name="rust-pane-$version-macos-universal"
app="dist/rust-pane.app"
rm -rf dist
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"

lipo -create -output "$app/Contents/MacOS/rust-pane" \
  target/aarch64-apple-darwin/release/rust-pane \
  target/x86_64-apple-darwin/release/rust-pane
lipo -info "$app/Contents/MacOS/rust-pane"

sed "s/@VERSION@/$version/g" packaging/macos/Info.plist > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist"
cp assets/icon/rust-pane.icns "$app/Contents/Resources/rust-pane.icns"

# Ad-hoc signature only: Apple Silicon does not run code without any
# signature. This is not a Developer ID signature, so Gatekeeper still
# blocks the first start (README: how to open an unsigned app).
codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"

# .zip keeps the bundle's links and attributes when made with ditto.
ditto -c -k --keepParent "$app" "dist/$name.zip"

# .dmg: the app next to a link to /Applications, for drag-to-install.
stage="dist/dmg"
mkdir -p "$stage"
cp -R "$app" "$stage/"
ln -s /Applications "$stage/Applications"
hdiutil create -volname "rust-pane $version" -srcfolder "$stage" -ov -format UDZO "dist/$name.dmg"
rm -rf "$stage"

ls -l dist
