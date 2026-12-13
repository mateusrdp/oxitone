#!/usr/bin/env bash
# Renders the hicolor PNG icons and the tray icon from the scalable icon.
# Run after changing data/io.github.oxitone.OxiTone.svg; needs rsvg-convert.

set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
svg="$root/data/io.github.oxitone.OxiTone.svg"

for size in 16 24 32 48 64 128 256 512; do
    dir="$root/data/icons/hicolor/${size}x${size}/apps"
    mkdir -p "$dir"
    rsvg-convert -w "$size" -h "$size" "$svg" -o "$dir/io.github.oxitone.OxiTone.png"
done
# The tray needs a bitmap (D44).
rsvg-convert -w 64 -h 64 "$svg" -o "$root/crates/oxitone-app/ui/tray-icon.png"
