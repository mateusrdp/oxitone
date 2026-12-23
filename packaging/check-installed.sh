#!/usr/bin/env bash
# Checks an installed OxiTone package: the files launchers and software
# centres look for, and that the binary finds every library it needs.
#
# Usage: check-installed.sh

set -euo pipefail

die() { echo "error: $*" >&2; exit 1; }

app_id="io.github.oxitone.OxiTone"
files=(
    /usr/bin/oxitone
    /usr/lib/oxitone/libonnxruntime.so
    "/usr/share/applications/$app_id.desktop"
    "/usr/share/metainfo/$app_id.metainfo.xml"
    "/usr/share/icons/hicolor/scalable/apps/$app_id.svg"
)
# Debian keeps the notices with the documentation, Fedora with the licences.
[[ -d /usr/share/licenses/oxitone ]] && notices=/usr/share/licenses/oxitone || notices=/usr/share/doc/oxitone
files+=("$notices"/{NOTICES.rust,COPYING.rnnoise,COPYING.onnxruntime,NOTICES.onnxruntime})
for size in 16 24 32 48 64 128 256 512; do
    files+=("/usr/share/icons/hicolor/${size}x${size}/apps/$app_id.png")
done
for file in "${files[@]}"; do
    [[ -f "$file" ]] || die "missing $file"
done

oxitone --version
# Linked libraries, and the ones the windowing stack opens at run time
# (D56): the package's dependencies must have installed all of them.
missing="$(ldd /usr/bin/oxitone | grep 'not found' || true)"
[[ -z "$missing" ]] || die "unresolved libraries: $missing"
missing="$(ldd /usr/lib/oxitone/libonnxruntime.so | grep 'not found' || true)"
[[ -z "$missing" ]] || die "unresolved libraries of ONNX Runtime: $missing"
# The GPU engines open their drivers at run time (D139).
! ldd /usr/bin/oxitone | grep -E 'libcuda|libnv|libvulkan|libonnx' ||
    die "linked to a library that not every system has"
for soname in libX11.so.6 libX11-xcb.so.1 libXcursor.so.1 libXi.so.6 libxkbcommon.so.0 \
    libxkbcommon-x11.so.0 libwayland-client.so.0 libwayland-cursor.so.0 libwayland-egl.so.1 \
    libEGL.so.1 libGL.so.1; do
    ldconfig -p | grep -q "^[[:space:]]*$soname " || die "$soname is not installed"
done
echo "ok: $(oxitone --version) installed with ${#files[@]} files and its run-time libraries"
