#!/bin/sh
# Makes target/dist/MyBRIR-VERSION-arm64.dmg and its checksum. Publishes nothing. The version is in the file VERSION.
set -eu
cd "$(dirname "$0")/../.."
VERSION=$(cat VERSION)
# No folder of this Mac in the program.
export RUSTFLAGS="--remap-path-prefix=$HOME/.cargo/registry/src=crates --remap-path-prefix=$PWD=mybrir --remap-path-prefix=$HOME=home"
export MACOSX_DEPLOYMENT_TARGET=14.4
crates/mac-app/app.sh
APP=target/MyBRIR.app
for program in mybrir mybrir-guard; do
    [ "$(lipo -archs "$APP/Contents/MacOS/$program")" = arm64 ]
done
if grep -raq "$HOME" "$APP"; then echo "a path of this Mac is in the app:"; grep -ral "$HOME" "$APP"; exit 1; fi
DIST=target/dist
DMG=$DIST/MyBRIR-$VERSION-arm64.dmg
rm -rf "$DIST/image" "$DMG"
mkdir -p "$DIST/image"
cp -R "$APP" "$DIST/image/"
ln -s /Applications "$DIST/image/Applications"
hdiutil create -volname "MyBRIR $VERSION" -srcfolder "$DIST/image" -fs HFS+ -format ULFO -ov "$DMG" > /dev/null
rm -rf "$DIST/image"
hdiutil verify "$DMG" > /dev/null 2>&1
(cd "$DIST" && shasum -a 256 "$(basename "$DMG")" | tee "$(basename "$DMG").sha256")
ls -la "$DMG"
