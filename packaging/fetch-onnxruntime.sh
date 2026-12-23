#!/usr/bin/env bash
# Puts Microsoft's build of ONNX Runtime, which the packages carry for the CPU
# engine of stem removal, into target/onnxruntime with its licence and notices.
#
# Usage: fetch-onnxruntime.sh
#
# Does nothing if it is there already.

set -euo pipefail

version=1.32.0
sha256=bb169b7e374731730d2ae406fb39de7be4b315f413a9132efe896261c31bb503

root="$(cd "$(dirname "$0")/.." && pwd)"
target="$root/target/onnxruntime"
[[ "$(cat "$target/VERSION" 2>/dev/null || true)" != "$version" ]] || exit 0

name="onnxruntime-linux-x64-$version"
mkdir -p "$target"
curl --proto '=https' --tlsv1.2 -fsSL -o "$target/$name.tgz" \
    "https://github.com/microsoft/onnxruntime/releases/download/v$version/$name.tgz"
echo "$sha256  $target/$name.tgz" | sha256sum --check --quiet
tar -xzf "$target/$name.tgz" -C "$target" --strip-components=1 --no-same-owner \
    "$name/lib/libonnxruntime.so.$version" "$name/LICENSE" "$name/ThirdPartyNotices.txt"
mv "$target/lib/libonnxruntime.so.$version" "$target/libonnxruntime.so"
rm -r "$target/lib" "$target/$name.tgz"
echo "$version" > "$target/VERSION"
