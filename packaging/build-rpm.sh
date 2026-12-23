#!/usr/bin/env bash
# Builds the RPM package into dist/ with cargo-generate-rpm.
#
# Usage: build-rpm.sh [VERSION]
#
# With VERSION, it is stamped into the tree first (set-version.sh). Needs the
# build dependencies (install-build-deps.sh), Rust and cargo-generate-rpm.
# The package is unsigned; build-rpm-repo.sh signs it.

set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"
[[ $# -eq 0 ]] || packaging/set-version.sh "$1"

packaging/fetch-onnxruntime.sh
packaging/notices.py write target/notices/NOTICES.rust
cargo build --release -p oxitone-app
mkdir -p dist
# RPM versions cannot contain "-"; "~" sorts a pre-release before its release.
version="$(sed -n '/^\[workspace.package\]/,/^\[/ s/^version = "\(.*\)"$/\1/p' Cargo.toml)"
cargo generate-rpm -p crates/oxitone-app -o dist/ -s "version = \"${version//-/\~}\""
ls dist/*.rpm
