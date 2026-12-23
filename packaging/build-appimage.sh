#!/usr/bin/env bash
# Builds the x86_64 AppImage and its .zsync file into dist/ (D60).
#
# Usage: build-appimage.sh [VERSION]
#
# With VERSION, it is stamped into the tree first (set-version.sh). Needs the
# build dependencies (install-build-deps.sh appimage), Rust, and appimagetool
# (APPIMAGETOOL, default: appimagetool on PATH). Build on the oldest base the
# AppImage should run on: the binary needs that glibc or newer. The build
# fails if it needs a glibc newer than MAX_GLIBC (default 2.34, AlmaLinux 9);
# set it higher for a local build on a newer system.
#
# Only the binary and ONNX Runtime, which it opens itself, are bundled. Every
# other library must match the system (PipeWire, GL/EGL, X11/Wayland) or is on
# the AppImage exclude list (fontconfig, libc), and the rest are opened from
# the system as the packages do.

set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
[[ $# -eq 0 ]] || packaging/set-version.sh "$1"

app_id="io.github.oxitone.OxiTone"
MAX_GLIBC="${MAX_GLIBC:-2.34}"
repo="${GITHUB_REPOSITORY:-mateusrdp/oxitone}"
appimagetool="$(command -v "${APPIMAGETOOL:-appimagetool}")" || die "appimagetool not found (set APPIMAGETOOL)"
version="$(sed -n '/^\[workspace.package\]/,/^\[/ s/^version = "\(.*\)"$/\1/p' Cargo.toml)"

packaging/fetch-onnxruntime.sh
packaging/notices.py write target/notices/NOTICES.rust
cargo build --release -p oxitone-app
# A newer build base would silently raise the glibc the README promises.
glibc="$(objdump -T target/release/oxitone target/onnxruntime/libonnxruntime.so | grep -o 'GLIBC_[0-9.]*' | sed 's/GLIBC_//' | sort -Vu | tail -n 1)"
echo "needs glibc $glibc"
[[ "$(printf '%s\n' "$glibc" "$MAX_GLIBC" | sort -V | tail -n 1)" == "$MAX_GLIBC" ]] ||
    die "the binary needs glibc $glibc, newer than $MAX_GLIBC"

appdir="target/appimage/OxiTone.AppDir"
rm -rf "$appdir"
install -Dm755 target/release/oxitone "$appdir/usr/bin/oxitone"
install -Dm644 target/onnxruntime/libonnxruntime.so -t "$appdir/usr/lib/oxitone"
install -Dm644 target/onnxruntime/LICENSE "$appdir/usr/share/doc/oxitone/COPYING.onnxruntime"
install -Dm644 target/onnxruntime/ThirdPartyNotices.txt \
    "$appdir/usr/share/doc/oxitone/NOTICES.onnxruntime"
# RNNoise is linked in; its BSD licence asks for the notice to come along.
install -Dm644 crates/oxitone-rnnoise-sys/rnnoise/COPYING "$appdir/usr/share/doc/oxitone/COPYING.rnnoise"
install -Dm644 target/notices/NOTICES.rust -t "$appdir/usr/share/doc/oxitone"
install -Dm644 LICENSE docs/Credits.md -t "$appdir/usr/share/doc/oxitone"
install -Dm644 "data/$app_id.desktop" -t "$appdir/usr/share/applications"
install -Dm644 "data/$app_id.metainfo.xml" -t "$appdir/usr/share/metainfo"
install -Dm644 "data/$app_id.svg" -t "$appdir/usr/share/icons/hicolor/scalable/apps"
for icon in data/icons/hicolor/*/apps/"$app_id.png"; do
    install -Dm644 "$icon" "$appdir/usr/share/${icon#data/}"
done
# appimagetool takes the desktop entry and icon from the AppDir's root.
ln -s "usr/share/applications/$app_id.desktop" "$appdir/$app_id.desktop"
ln -s "usr/share/icons/hicolor/scalable/apps/$app_id.svg" "$appdir/$app_id.svg"
ln -s "usr/share/icons/hicolor/256x256/apps/$app_id.png" "$appdir/.DirIcon"
# The runtime sets APPDIR and APPIMAGE and execs AppRun; the binary needs no
# wrapper because it finds the bundled library by its own path.
ln -s usr/bin/oxitone "$appdir/AppRun"

mkdir -p dist
output="dist/OxiTone-$version-x86_64.AppImage"
# Update information for AppImageUpdate: the newest final release's .zsync.
update_info="gh-releases-zsync|${repo%%/*}|${repo#*/}|latest|OxiTone-*-x86_64.AppImage.zsync"
# appimagetool is itself an AppImage; extracting it avoids needing FUSE. It
# writes the .zsync into the working directory.
(cd dist && ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$appimagetool" -u "$update_info" \
    "$root/$appdir" "$(basename "$output")")
ls -l "$output" "$output.zsync"
