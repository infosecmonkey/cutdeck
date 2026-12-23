#!/bin/bash
# Make the app icons from assets/icon-source.png (square, transparent corners).
set -euo pipefail
cd "$(dirname "$0")/.."
SET=$(mktemp -d)/CutDeck.iconset
mkdir "$SET"
trap 'rm -rf "$(dirname "$SET")"' EXIT
for size in 16 32 128 256 512; do
    for scale in 1 2; do
        px=$((size * scale))
        name="icon_${size}x${size}"; [[ $scale == 2 ]] && name+="@2x"
        # Apple's grid leaves a margin: the plate is 824 of 1024 px, here 1228 of 1254.
        art=$((px * 842 / 1024))
        sips -z $art $art assets/icon-source.png --out "$SET/$name.png" >/dev/null
        sips -p $px $px "$SET/$name.png" >/dev/null
    done
done
cp "$SET/icon_512x512.png" assets/icon-512.png
iconutil -c icns "$SET" -o assets/CutDeck.icns
