#!/bin/bash
# Build "CutDeck.app" in dist/.
set -euo pipefail
cd "$(dirname "$0")/.."

# Universal binary (Apple Silicon + Intel) when both targets are installed:
#   rustup target add aarch64-apple-darwin x86_64-apple-darwin
BIN=target/release/cutdeck
if rustup target list --installed 2>/dev/null | grep -q x86_64-apple-darwin &&
   rustup target list --installed 2>/dev/null | grep -q aarch64-apple-darwin; then
    cargo build --release --target aarch64-apple-darwin --target x86_64-apple-darwin
    mkdir -p target/universal
    lipo -create -output target/universal/cutdeck \
        target/aarch64-apple-darwin/release/cutdeck \
        target/x86_64-apple-darwin/release/cutdeck
    BIN=target/universal/cutdeck
else
    cargo build --release
fi

APP="dist/CutDeck.app"
VERSION=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$BIN" "$APP/Contents/MacOS/cutdeck"
cp assets/CutDeck.icns "$APP/Contents/Resources/AppIcon.icns"

cat > "$APP/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key>               <string>CutDeck</string>
  <key>CFBundleDisplayName</key>        <string>CutDeck</string>
  <key>CFBundleIdentifier</key>         <string>com.infosecmonkey.cutdeck</string>
  <key>CFBundleExecutable</key>         <string>cutdeck</string>
  <key>CFBundleIconFile</key>           <string>AppIcon</string>
  <key>CFBundlePackageType</key>        <string>APPL</string>
  <key>CFBundleShortVersionString</key> <string>${VERSION}</string>
  <key>CFBundleVersion</key>            <string>${VERSION}</string>
  <key>LSMinimumSystemVersion</key>     <string>11.0</string>
  <key>NSHighResolutionCapable</key>    <true/>
</dict>
</plist>
PLIST

# SIGN_IDENTITY is set by make-dmg.sh. Without it the app is signed ad hoc, which is
# enough to run it on this Mac.
if [[ -n "${SIGN_IDENTITY:-}" ]]; then
    codesign --force --options runtime --timestamp --sign "$SIGN_IDENTITY" "$APP"
else
    codesign --force --sign - "$APP"
fi
echo "Built $APP"
echo "Open it with:  open \"$APP\"   (or drag it to /Applications)"
