#!/bin/sh
# Builds the phase 0 test program as an app, because macOS gives the permission to
# capture audio to apps: target/TapSpike.app. Run it with
#   open -W -n target/TapSpike.app --args route ... --log FILE
set -eu
cd "$(dirname "$0")/../.."
cargo build --release -p mac-audio
APP=target/TapSpike.app
mkdir -p "$APP/Contents/MacOS"
cp target/release/tap-spike "$APP/Contents/MacOS/"
cat > "$APP/Contents/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>eu.kamikami.mybrir.spike</string>
<key>CFBundleName</key><string>MyBRIR tap test</string>
<key>CFBundleExecutable</key><string>tap-spike</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>14.4</string>
<key>LSUIElement</key><true/>
<key>NSAudioCaptureUsageDescription</key><string>MyBRIR equalizes the sound of your apps. Nothing is saved.</string>
<key>NSMicrophoneUsageDescription</key><string>The test reads back what arrived at the BlackHole device.</string>
</dict></plist>
P
codesign --force --sign - "$APP"
