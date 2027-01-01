#!/bin/sh
# Builds the app target/MyBRIR.app, complete: it runs without this folder. macOS gives permissions to apps, and every
# rebuild of an ad-hoc signed app loses them.
# `PROFILE=quick` builds in seconds; measure with the default, `release`. `APP=target/try/MyBRIR.app` leaves the other alone.
set -eu
cd "$(dirname "$0")/../.."
PROFILE=${PROFILE:-release}
VERSION=$(cat VERSION)
cargo build --locked --profile "$PROFILE" -p mac-app --bin mybrir -p mac-audio --bin mybrir-guard
APP=${APP:-target/MyBRIR.app}
# All anew. A running app keeps its old files open.
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources/test_suite"
cp "target/$PROFILE/mybrir" "target/$PROFILE/mybrir-guard" "$APP/Contents/MacOS/"
cp -R crates/mac-app/ui "$APP/Contents/Resources/ui"
cp "test_suite/Michelle's RED tuning.effetune_preset" "test_suite/20 - 看花.flac" "$APP/Contents/Resources/test_suite/"
cp crates/mac-app/icon/MyBRIR.icns LICENSE "$APP/Contents/Resources/"
python3 tools/licences.py "$APP/Contents/Resources/THIRD-PARTY-LICENSES.txt"
find "$APP" -name .DS_Store -delete
cat > "$APP/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>eu.kamikami.mybrir</string>
<key>CFBundleName</key><string>MyBRIR</string>
<key>CFBundleExecutable</key><string>mybrir</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIconFile</key><string>MyBRIR</string>
<key>CFBundleShortVersionString</key><string>$VERSION</string>
<key>CFBundleVersion</key><string>${VERSION}1</string>
<key>LSMinimumSystemVersion</key><string>14.4</string>
<key>LSApplicationCategoryType</key><string>public.app-category.music</string>
<key>NSHumanReadableCopyright</key><string>GNU AGPL 3.0, github.com/palipeli/MyBRIR</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSAudioCaptureUsageDescription</key><string>MyBRIR equalizes the sound of your apps. It saves sound only when you record.</string>
</dict></plist>
P
# What lies in it first.
codesign --force --sign - --identifier eu.kamikami.mybrir.guard "$APP/Contents/MacOS/mybrir-guard"
codesign --force --sign - "$APP"
codesign --verify --strict "$APP"
