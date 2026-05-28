#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

swift build -c release

APP_DIR=".build/CDXSwitcher.app"
EXECUTABLE=".build/release/CDXSwitcher"
VERSION="$(awk -F '"' '/^version = / { print $2; exit }' ../../Cargo.toml)"

if [[ -e "$APP_DIR" ]]; then
  /usr/bin/trash "$APP_DIR"
fi
mkdir -p "$APP_DIR/Contents/MacOS" "$APP_DIR/Contents/Resources"
cp "$EXECUTABLE" "$APP_DIR/Contents/MacOS/CDXSwitcher"
cp "Resources/CDXSwitcher.icns" "$APP_DIR/Contents/Resources/CDXSwitcher.icns"
cp "Resources/CDXSwitcherLogo.png" "$APP_DIR/Contents/Resources/CDXSwitcherLogo.png"

cat > "$APP_DIR/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN"
  "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key>
  <string>CDXSwitcher</string>
  <key>CFBundleIdentifier</key>
  <string>local.cdx.CDXSwitcher</string>
  <key>CFBundleName</key>
  <string>CDX Switcher</string>
  <key>CFBundleDisplayName</key>
  <string>CDX Switcher</string>
  <key>CFBundleIconFile</key>
  <string>CDXSwitcher</string>
  <key>CFBundlePackageType</key>
  <string>APPL</string>
  <key>CFBundleShortVersionString</key>
  <string>${VERSION}</string>
  <key>CFBundleVersion</key>
  <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>
  <string>14.0</string>
  <key>LSUIElement</key>
  <true/>
  <key>NSUserNotificationAlertStyle</key>
  <string>banner</string>
  <key>NSHighResolutionCapable</key>
  <true/>
</dict>
</plist>
PLIST

echo "$PWD/$APP_DIR"
