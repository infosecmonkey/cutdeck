#!/bin/bash
# Build a DMG to hand to other people: dist/CutDeck-<version>.dmg
#
#   scripts/make-dmg.sh               signed, for testing here
#   scripts/make-dmg.sh --notarize    also approved by Apple, so it opens on other Macs
#
# Needs a "Developer ID Application" certificate. Notarizing uploads the DMG to Apple
# with credentials saved once in the keychain (any profile for the same team works;
# choose another with NOTARY_PROFILE=name):
#   xcrun notarytool store-credentials CutDeck-notary --apple-id YOU@EXAMPLE.COM --team-id TEAMID
set -euo pipefail
cd "$(dirname "$0")/.."

PROFILE="${NOTARY_PROFILE:-CutDeck-notary}"
NOTARIZE=no
case "${1:-}" in
    --notarize) NOTARIZE=yes ;;
    "") ;;
    *) echo "usage: $0 [--notarize]" >&2; exit 2 ;;
esac

SIGN_IDENTITY=$(security find-identity -v -p codesigning | awk -F'"' '/Developer ID Application/ { print $2; exit }')
if [[ -z "$SIGN_IDENTITY" ]]; then
    echo "No 'Developer ID Application' certificate found in the keychain." >&2
    exit 1
fi
if [[ $NOTARIZE == yes ]] && ! xcrun notarytool history --keychain-profile "$PROFILE" >/dev/null 2>&1; then
    echo "Notary profile '$PROFILE' doesn't work. See the top of this script." >&2
    exit 1
fi

export SIGN_IDENTITY
scripts/make-app.sh
APP="dist/CutDeck.app"
codesign --verify --strict "$APP"

VERSION=$(/usr/libexec/PlistBuddy -c "Print CFBundleShortVersionString" "$APP/Contents/Info.plist")
DMG="dist/CutDeck-$VERSION.dmg"
STAGE=$(mktemp -d)
trap 'rm -rf "$STAGE"' EXIT

make_dmg() {
    rm -rf "${STAGE:?}"/*
    ditto "$APP" "$STAGE/CutDeck.app"
    ln -s /Applications "$STAGE/Applications"
    hdiutil create -volname CutDeck -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
    codesign --sign "$SIGN_IDENTITY" --timestamp "$DMG"
}

make_dmg
if [[ $NOTARIZE == yes ]]; then
    # One upload covers the DMG and the app in it.
    xcrun notarytool submit "$DMG" --keychain-profile "$PROFILE" --wait
    xcrun stapler staple "$DMG"
    spctl --assess --type open --context context:primary-signature -v "$DMG"
    spctl --assess --type execute -v "$APP"
    echo "Ready to share: $DMG"
else
    echo "Built $DMG, signed but NOT notarized: other Macs will refuse to open it."
fi
