#!/usr/bin/env bash
# Builds the Debian package into dist/ with cargo-deb.
#
# Usage: build-deb.sh [VERSION]
#
# With VERSION, it is stamped into the tree first (set-version.sh). Needs the
# build dependencies (install-build-deps.sh deb), Rust and cargo-deb.

set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
[[ $# -eq 0 ]] || packaging/set-version.sh "$1"

packaging/fetch-onnxruntime.sh
packaging/notices.py write target/notices/NOTICES.rust
cargo deb -p oxitone-app --output dist/
ls dist/*.deb
