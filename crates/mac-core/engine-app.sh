#!/bin/sh
# Builds the windowless test app target/MyBRIREngine.app: macOS gives permissions to apps. Every
# rebuild of an ad-hoc signed app loses them. Run it with `open -W -n --stdout FILE APP --args ...`;
# first `--ask`, which touches no audio device.
set -eu
cd "$(dirname "$0")/../.."
cargo build --release -p mac-core -p mac-audio --bin mybrir-engine --bin mybrir-guard
APP=target/MyBRIREngine.app
mkdir -p "$APP/Contents/MacOS"
cp target/release/mybrir-engine target/release/mybrir-guard "$APP/Contents/MacOS/"
cat > "$APP/Contents/Info.plist" <<'P'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>eu.kamikami.mybrir.engine</string>
<key>CFBundleName</key><string>MyBRIR engine test</string>
<key>CFBundleExecutable</key><string>mybrir-engine</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSMinimumSystemVersion</key><string>14.4</string>
<key>LSUIElement</key><true/>
<key>NSAudioCaptureUsageDescription</key><string>MyBRIR equalizes the sound of your apps. Nothing is saved.</string>
</dict></plist>
P
codesign --force --sign - --identifier eu.kamikami.mybrir.guard "$APP/Contents/MacOS/mybrir-guard"
codesign --force --sign - "$APP"
