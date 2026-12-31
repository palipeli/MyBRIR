#!/bin/sh
# Builds the app target/MyBRIR.app for trying it with real sound: macOS gives permissions to apps.
# Every rebuild of an ad-hoc signed app loses them. It still reads its page from `crates/mac-app/ui`.
# `PROFILE=quick` builds in seconds; measure with the default, `release`.
set -eu
cd "$(dirname "$0")/../.."
PROFILE=${PROFILE:-release}
cargo build --profile "$PROFILE" -p mac-app --bin mybrir
APP=target/MyBRIR.app
mkdir -p "$APP/Contents/MacOS"
# A new file: a running app keeps the old one.
rm -f "$APP/Contents/MacOS/mybrir"
cp "target/$PROFILE/mybrir" "$APP/Contents/MacOS/"
cat > "$APP/Contents/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>eu.kamikami.mybrir</string>
<key>CFBundleName</key><string>MyBRIR</string>
<key>CFBundleExecutable</key><string>mybrir</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>14.4</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSAudioCaptureUsageDescription</key><string>MyBRIR equalizes the sound of your apps. Nothing is saved.</string>
</dict></plist>
P
codesign --force --sign - "$APP"
